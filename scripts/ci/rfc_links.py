#!/usr/bin/env python3
"""Check Markdown section citations of RFCs in tracked Rust and Markdown files.

Only a citation is checked: link text starting `RFC <number>` and a URL to an RFC document
(`…/rfc/rfcN…`). Info pages, errata searches and free-text labels are left alone. A
citation's text must name the RFC and section its URL points at:
`[RFC 1035 §4.2.2](https://www.rfc-editor.org/rfc/rfc1035.html#section-4.2.2)`. A `§§` range
links its first section. Offline by default (the `policy` job); `--online` also fetches each
cited RFC page once from www.rfc-editor.org and confirms every anchor exists.
"""

import argparse
import os
import re
import subprocess
import sys
import urllib.request

LINK = re.compile(r"\[(RFC \d[^\]]*)\]\((https?://[^)\s]*rfc-editor\.org/rfc/rfc[^)\s]*)\)")
URL = re.compile(r"https://www\.rfc-editor\.org/rfc/rfc(\d+)\.html(?:#(section|appendix)-([0-9A-Za-z.]+))?")
TEXT = re.compile(r"RFC (\d+)(?: (§§?|Appendix )\s*([0-9A-Za-z.]+))?")


def check_link(text, url):
    """The problem with one link, or None when its text and URL agree."""
    u = URL.fullmatch(url)
    if not u:
        return "not a canonical https://www.rfc-editor.org/rfc/rfcN.html[#section-X] URL"
    t = TEXT.match(text)
    if t[1] != u[1]:
        return f"text cites RFC {t[1]} but URL is rfc{u[1]}"
    cited = t[3].rstrip(".") if t[3] else None
    anchor = u[3]
    if (cited is None) != (anchor is None):
        return "text and URL disagree on whether a section is cited"
    if cited is not None:
        kind = "appendix" if t[2] == "Appendix " else "section"
        if (kind, cited) != (u[2], anchor):
            return f"text cites {kind} {cited} but URL anchor is {u[2]}-{anchor}"
    return None


def links(paths):
    """Every RFC citation link as (path, line number, text, url)."""
    for path in paths:
        if os.path.islink(path):
            continue
        with open(path, encoding="utf-8", errors="replace") as f:
            for n, line in enumerate(f, 1):
                for m in LINK.finditer(line):
                    yield path, n, m[1], m[2]


def tracked():
    """Tracked Rust and Markdown files."""
    out = subprocess.run(["git", "ls-files", "-z", "*.rs", "*.md"], check=True,
                         capture_output=True, text=True).stdout
    return [p for p in out.split("\0") if p]


def missing_anchors(found):
    """Links whose anchor is absent from the fetched RFC page (network)."""
    pages = {}
    for path, n, text, url in found:
        page, _, anchor = url.partition("#")
        if not anchor:
            continue
        if page not in pages:
            with urllib.request.urlopen(page, timeout=30) as r:
                pages[page] = r.read().decode("utf-8", "replace")
        if f'id="{anchor}"' not in pages[page]:
            yield path, n, text, url


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--online", action="store_true", help="also confirm anchors exist")
    parser.add_argument("paths", nargs="*", help="files to scan (default: tracked .rs/.md)")
    args = parser.parse_args(argv)
    found = list(links(args.paths or tracked()))
    bad = [(p, n, f"{problem}: [{t}]({u})") for p, n, t, u in found
           if (problem := check_link(t, u))]
    if args.online and not bad:
        bad = [(p, n, f"anchor not found: {u}") for p, n, _, u in missing_anchors(found)]
    for path, n, msg in bad:
        print(f"{path}:{n}: {msg}", file=sys.stderr)
    print(f"{len(found)} RFC citation(s) checked, {len(bad)} problem(s)")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
