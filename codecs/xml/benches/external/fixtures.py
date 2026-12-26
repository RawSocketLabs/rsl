"""Use the Rust comparison corpus and reject any change of wire work before timing."""

import hashlib
import re
import subprocess
import xml.etree.ElementTree as ET
from typing import NamedTuple

SOAP = b'http://www.w3.org/2003/05/soap-envelope'
DEVICE = b'urn:example:inventory:v1'
S = b'xmlns:s="' + SOAP + b'"'
D = b'xmlns:d="' + DEVICE + b'"'
# Characterization of cross_library at ededd9c. Update only with a reviewed
# change to the Rust fixture. All smaller cases use the same model builders.
GOLDEN = {
    ("report", 20000): "f32afb6286a12b9f1eee445c473cd3eaa47d6acfb12a73418e3e37c1221c1305",
    ("soap", 12000): "53214aebf074992e0c9e724693290efe32777c862a7c08bf339952bee4d9714e",
}


class Case(NamedTuple):
    name: str
    rows: int
    wire: bytes
    expected: bytes
    variant: str = ""

    @property
    def label(self):
        return f"{self.name}/{self.variant}" if self.variant else self.name

    def argv(self, worker, warmups=0, samples=0):
        return [*worker, self.name, str(len(self.wire)), str(warmups), str(samples)]

    def run(self, worker, *, expanded_names=False):
        result = subprocess.run(self.argv(worker), input=self.wire, capture_output=True,
                                timeout=30)
        if result.returncode == 3:
            return "rejected"
        if result.returncode == 4:
            return "suffix"
        if result.returncode:
            raise RuntimeError(f"{worker} failed ({result.returncode}): {result.stderr!r}")
        output = result.stdout
        if not output:
            raise ValueError(f"{worker} returned no verification output")
        # XmlSerializer emits the root's own namespace last. Allow exactly this
        # permutation on the root and leave the measured bytes untouched.
        if self.name.startswith("soap-"):
            prefix = b"<s:Envelope " + D + b" " + S + b">"
            if output.startswith(prefix):
                output = b"<s:Envelope " + S + b" " + D + b">" + output[len(prefix):]
        # The read-only Go and JAXB comparisons let their encoders choose
        # prefixes. These fixtures have no QName-valued attributes or text.
        if expanded_names:
            return ("match" if ET.tostring(ET.fromstring(output)) ==
                    ET.tostring(ET.fromstring(self.expected)) else "different")
        return "match" if output == self.expected else "different"


def cases(rust, extended):
    for kind, large in (("report", 20000), ("soap", 12000)):
        for rows in (1, 1024, large):
            wire = subprocess.check_output([*rust, kind, str(rows)], timeout=30)
            if rows == large and hashlib.sha256(wire).hexdigest() != GOLDEN[kind, rows]:
                raise ValueError(f"changed {kind} fixture")
            # These fixtures contain no mixed content. Only the SOAP input is indented.
            compact = re.sub(rb">\n *<", b"><", wire)
            yield Case(kind + "-read", rows, wire, compact)
            yield Case(kind + "-write", rows, wire, compact)
            if kind == "report":
                ids = f"{rows} {rows * (rows - 1) // 2}\n".encode()
                yield Case("ids", rows, wire, ids)
                if extended:
                    yield Case("tree", rows, wire, ids)


def shapes(base):
    """Change XML spelling or the distribution of an equal number of wire bytes."""
    doc = base.wire
    compact = base.expected
    rows = base.rows
    for name, wire in (
        ("indented", doc),
        ("compact", compact),
        ("local-prefix", doc.replace(b" " + D, b"").replace(
            b"<d:Device ", b"<d:Device " + D + b" ")),
        ("cdata", doc.replace(b"&amp;", b"<![CDATA[&]]>")),
        ("references", doc.replace(b"Field &amp; Lab ", b"".join(
            b"&#%d;" % c for c in b"Field & Lab "))),
    ):
        yield Case("soap-read", rows, wire, compact, name)

    # Each variant adds exactly 160 bytes per row on the wire, in aggregate.
    # Dense references represent fewer decoded bytes. Keep the ordinary suffix
    # (including the ID) on every row to check that all devices survived.
    for name, payload, count in (
        ("plain", b"x" * 160, rows),
        ("unicode", "測定📡".encode() * 16, rows),
        ("dense", b"&amp;" * 32, rows),
        ("skewed", b"x" * (160 * rows), 1),
    ):
        start = b"<d:Model>"
        wire = doc.replace(start, start + payload, count)
        expected = compact.replace(start, start + payload, count)
        for op in ("soap-read", "soap-write"):
            yield Case(op, rows, wire, expected, name)


def probes(case):
    """Yield modified inputs and the subset of binding outcomes we enforce."""
    doc = case.wire
    value = b"Field &amp; Lab 0"
    start = b'<d:Device id="37">'
    model = b"<d:Model>" + value + b"</d:Model>"
    enabled = b"<d:Enabled>true</d:Enabled>"
    serial = b"<d:SerialNumber>100000</d:SerialNumber>"
    header = b'<s:Header><d:Trace s:mustUnderstand="true">abc</d:Trace></s:Header>'
    fault = (b'<s:Fault><s:Code><s:Value>s:Receiver</s:Value></s:Code>'
             b'<s:Reason><s:Text xml:lang="en">Offline</s:Text></s:Reason></s:Fault>')

    # Every stack must recover identical values on these equivalent documents.
    common = dict.fromkeys(("rsl", "rsl-deny", "gsoap", "dotnet"), "match")
    yield "prefix", doc.replace(b"xmlns:d=", b"xmlns:i=").replace(b"d:", b"i:"), common
    yield "default", doc.replace(D, b'xmlns="' + DEVICE + b'"').replace(b"d:", b""), common
    yield "numeric-boolean", doc.replace(b">true<", b">1<"), common
    yield "utf8-bom", b"\xef\xbb\xbf" + doc, common
    yield "character-reference", doc.replace(value, b"Field &#38; Lab &#x30;"), common
    yield "mixed-cdata", doc.replace(value, b"Field <![CDATA[&]]> Lab 0"), common
    yield "legal-prolog", b'<?xml version="1.0" encoding="UTF-8"?>\n<!-- ok -->\n' + doc, common
    yield "legal-pi", doc.replace(b"<s:Body>", b"<?trace ok?><s:Body>"), common
    yield "mixed-comments", doc.replace(b"Lab 0", b"La<!-- break -->b 0"), common
    yield "entity-id", doc.replace(b'id="37"', b'id="&#x33;7"'), common
    yield "whitespace-bool", doc.replace(b">true<", b"> true <"), common

    # Pin the Rust contract. Record changes in third-party binding policies
    # without treating those policies as XML validity rules.
    same = {"rsl": "match", "rsl-deny": "match"}
    ignored = {"rsl": "match", "rsl-deny": "rejected"}
    changed = {"rsl": "different", "rsl-deny": "rejected"}
    rejected = {"rsl": "rejected", "rsl-deny": "rejected"}
    yield "legal-epilog", doc + b"\n<!-- delivered -->", same
    yield "plus-uint", doc.replace(b">100000<", b">+100000<"), same
    yield "out-of-order", re.sub(serial + rb"\s*" + enabled, enabled + serial, doc), same
    yield "wrong-device-uri", doc.replace(DEVICE, b"urn:other"), changed
    yield "shadowed-uri", doc.replace(start, b'<d:Device xmlns:d="urn:other" id="37">'), changed
    foreign = b'<d:Device id="37" xmlns:a="urn:v" a:id="0">'
    yield "foreign-same-name", doc.replace(start, foreign), ignored
    yield "qualified-id", doc.replace(start, b'<d:Device d:id="37">'), rejected
    yield "missing-id", doc.replace(start, b"<d:Device>"), rejected
    yield "missing-model", doc.replace(model, b""), rejected
    nil = b'<d:Model xmlns:x="http://www.w3.org/2001/XMLSchema-instance" x:nil="true"/>'
    yield "nil-required", doc.replace(model, nil), changed
    yield "nonzero-boolean", doc.replace(b">true<", b">2<"), rejected
    yield "overflow", doc.replace(b">100000<", b">4294967296<"), rejected
    yield "duplicate-scalar", doc.replace(enabled, enabled + b"<d:Enabled>false</d:Enabled>"), rejected
    yield "unknown-field", doc.replace(start, start + b"<d:Vendor>v</d:Vendor>"), ignored
    yield "soap11", doc.replace(SOAP, b"http://schemas.xmlsoap.org/soap/envelope/"), rejected
    yield "wrong-root", doc.replace(b"Envelope", b"Message"), rejected
    yield "missing-body", re.sub(rb"<s:Body>.*?</s:Body>", b"", doc, flags=re.S), rejected
    yield "duplicate-body", doc.replace(b"</s:Body>", b"</s:Body><s:Body/>"), rejected
    yield "must-understand", doc.replace(b"<s:Body>", header + b"<s:Body>"), ignored
    yield "fault", re.sub(rb"<d:Device .*?</d:Device>", fault, doc, flags=re.S), changed
    yield "fault-and-device", doc.replace(b"</s:Body>", fault + b"</s:Body>"), ignored

    # XML well-formedness, namespace and encoding errors.
    duplicate = b'<d:Device id="37" xmlns:a="urn:v" xmlns:b="urn:v" a:x="0" b:x="1">'
    yield "duplicate-expanded", doc.replace(start, duplicate), rejected
    yield "duplicate-id", doc.replace(start, b'<d:Device id="37" id="1">'), rejected
    yield "no-prefix-binding", doc.replace(b"xmlns:d=", b"xmlns:q="), rejected
    yield "invalid-ref", doc.replace(b"Lab 0", b"Lab &#0;"), rejected
    yield "invalid-utf8", doc.replace(b"Lab 0", b"Lab \xff"), rejected
    yield "bad-comment", doc.replace(b"Lab 0", b"La<!-- a--b -->b 0"), rejected
    yield "unknown-entity", doc.replace(b"Lab 0", b"Lab &unknown;"), rejected
    yield "non-xml-char", doc.replace(b"Lab 0", b"Lab \x01"), rejected
    yield "bad-close", doc.replace(b"</s:Envelope>", b"</s:Wrong>"), rejected
    yield "truncated", doc[:-1], rejected
    yield "second-root", doc + b"<second/>", rejected
    yield "junk", doc + b"junk", rejected
