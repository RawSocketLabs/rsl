"""Acceptance checks against the W3C XML Test Suite 2013-09-23, offline."""

import csv
import hashlib
import io
import re
import subprocess
import xml.etree.ElementTree as ET
from pathlib import PurePosixPath
from xml.parsers import expat
from zipfile import ZipFile

# https://www.w3.org/XML/Test/xmlts20130923.zip
SHA256 = "f9510b3532926e1b4c2e54855b021e4b8a66ec98a5337dcf4ff07e8a41968deb"


def supported(test, doc):
    if (test.get("TYPE") not in {"valid", "invalid", "not-wf"}
            or "1.0" not in test.get("VERSION", "1.0").split()
            or "5" not in test.get("EDITION", "5").split()
            or test.get("NAMESPACE") == "no"
            or test.get("ENTITIES", "none") != "none"
            or b"<!DOCTYPE" in doc):
        return False
    try:
        text = doc.decode("utf-8-sig")
    except UnicodeDecodeError:
        return False
    if text.startswith(("<\0", "\0<", "\0\0")):
        return False
    decl = re.match(r"""<\?xml\s+[^?]*?\bencoding\s*=\s*['"]([^'"]*)['"]""", text)
    return not decl or decl.group(1).lower() == "utf-8"


def selected(suite):
    # Read only members of the pinned archive. Catalogs can have several top-level TESTs.
    index = suite.read("xmlconf/xmlconf.xml").decode()
    for path in re.findall(r'SYSTEM "([^"]+\.xml)"', index):
        if "1.1/" in path:
            continue
        source = PurePosixPath("xmlconf") / path
        catalog = re.sub(br"^<\?xml\s+.*?\?>", b"", suite.read(str(source)))
        for test in ET.fromstring(b"<catalog>" + catalog + b"</catalog>").iter("TEST"):
            member = str(source.parent / test.attrib["URI"])
            doc = suite.read(member)
            if supported(test, doc):
                yield test, member, doc


def check(archive, rust, directory):
    data = archive.read_bytes()
    if hashlib.sha256(data).hexdigest() != SHA256:
        raise ValueError("expected the W3C xmlts20130923.zip archive")
    failed = []
    counts = [0, 0]
    with ZipFile(io.BytesIO(data)) as suite, (directory / "xmlts.csv").open("w", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(["id", "member", "type", "spec", "expected", "reader", "document", "expat"])
        for test, member, doc in selected(suite):
            # The catalog's "invalid" denotes a validity failure. A nonvalidating
            # processor accepts well-formed input regardless of DTD validity.
            kind = test.attrib["TYPE"]
            expected = int(kind != "not-wf")
            counts[expected] += 1
            result = subprocess.check_output([*rust, "xml-check", str(len(doc))],
                                             input=doc, timeout=10)
            reader, document = map(int, result.split())
            try:
                expat.ParserCreate(namespace_separator=chr(31)).Parse(doc, True)
                other = 1
            except expat.ExpatError:
                other = 0
            writer.writerow([test.attrib["ID"], member, kind, test.get("RECOMMENDATION", "XML1.0"),
                             expected, reader, document, other])
            if not expected == reader == document == other:
                failed.append(test.attrib["ID"])
    if failed or counts != [197, 68]:
        raise ValueError(f"unexpected XML Test Suite selection {counts} or results {failed}")
    print(f"W3C subset passed with RSL and {expat.EXPAT_VERSION}: {counts[1]} yes, {counts[0]} no")
