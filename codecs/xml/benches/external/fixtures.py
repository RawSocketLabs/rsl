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


def probes(case):
    """Return one-device variants and required outcomes (None means observe)."""
    doc = case.wire
    value = b"Field &amp; Lab 0"
    start = b'<d:Device id="37">'
    # The first group must bind identically on every stack.
    yield "prefix", doc.replace(b"xmlns:d=", b"xmlns:i=").replace(b"d:", b"i:"), "match"
    yield "default", doc.replace(D, b'xmlns="' + DEVICE + b'"').replace(b"d:", b""), "match"
    yield "numeric-boolean", doc.replace(b">true<", b">1<"), "match"
    yield "utf8-bom", b"\xef\xbb\xbf" + doc, "match"
    yield "character-reference", doc.replace(value, b"Field &#38; Lab &#x30;"), "match"
    yield "mixed-cdata", doc.replace(value, b"Field <![CDATA[&]]> Lab 0"), "match"
    # Compare binding policies. The closed RSL model rejects these except for legal Misc.
    yield "legal-epilog", doc + b"\n<!-- delivered -->", None
    yield "wrong-device-uri", doc.replace(DEVICE, b"urn:other"), None
    yield "shadowed-uri", doc.replace(start, b'<d:Device xmlns:d="urn:other" id="37">'), None
    yield "qualified-id", doc.replace(start, b'<d:Device d:id="37">'), None
    yield "missing-id", doc.replace(start, b"<d:Device>"), None
    yield "missing-model", doc.replace(b"<d:Model>" + value + b"</d:Model>", b""), None
    yield "nonzero-boolean", doc.replace(b">true<", b">2<"), None
    yield "overflow", doc.replace(b">100000<", b">4294967296<"), None
    yield "unknown-field", doc.replace(start, start + b"<d:Vendor>v</d:Vendor>"), None
    yield "soap11", doc.replace(SOAP, b"http://schemas.xmlsoap.org/soap/envelope/"), None
    header = b'<s:Header><d:Trace s:mustUnderstand="true">abc</d:Trace></s:Header>'
    yield "must-understand", doc.replace(b"<s:Body>", header + b"<s:Body>"), None
    fault = (b'<s:Fault><s:Code><s:Value>s:Receiver</s:Value></s:Code>'
             b'<s:Reason><s:Text xml:lang="en">Offline</s:Text></s:Reason></s:Fault>')
    yield "fault", re.sub(rb"<d:Device .*?</d:Device>", fault, doc, flags=re.S), None
    yield "duplicate-id", doc.replace(start, b'<d:Device id="37" id="1">'), None
    yield "bad-close", doc.replace(b"</s:Envelope>", b"</s:Wrong>"), None
    yield "truncated", doc[:-1], None
    yield "second-root", doc + b"<second/>", None
