#!/usr/bin/env python3
"""List and download the standards pinned in standards.toml. Nothing is stored in the repository.

  scripts/standards.py                what is here and how to obtain each missing edition
  scripts/standards.py fetch [id...]  download open documents (all by default) and check hashes

Files go to $RSL_STANDARDS_DIR, or ~/.cache/rsl/standards. To use a personal copy, save it
there under the name `list` prints. Needs Python 3.11 or newer.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import http.client
import os
from pathlib import Path
import sys
import tempfile
import urllib.error
import urllib.parse
import urllib.request

try:
    import tomllib
except ModuleNotFoundError:
    sys.exit("error: scripts/standards.py needs Python 3.11 or newer")

ROOT = Path(__file__).resolve().parent.parent
MAX_BYTES = 64 * 1024 * 1024


class Problem(Exception):
    """Something the reader can act on; the message is the whole explanation."""


def load(path):
    """Every pinned document as {id, edition, file, title, access, url, sha256?, note?}."""
    data = tomllib.loads(path.read_text())
    pins, entries = data["baseline"], data["document"]
    if pins.keys() != entries.keys():
        raise Problem(f"{path}: not in both tables: {sorted(pins.keys() ^ entries.keys())}")
    documents = []
    for name in sorted(pins):
        entry = entries[name]
        if entry["access"] not in ("open", "manual", "paid"):
            raise Problem(f"{path}: {name}: access must be open, manual or paid")
        if (entry["access"] == "open") != ("sha256" in entry):
            raise Problem(f"{path}: {name}: only open documents must have a sha256")
        if not entry["url"].startswith("https://"):
            raise Problem(f"{path}: {name}: the address must be https")
        # W3C publishes HTML standards at directory URLs. Other publishers name the file.
        endings = {".txt": ".txt", ".html": ".html", "/": ".html"}
        suffix = next((s for end, s in endings.items() if entry["url"].endswith(end)), ".pdf")
        documents.append({**entry, "id": name, "edition": pins[name],
                          "file": f"{name}@{pins[name]}{suffix}"})
    return documents


def store():
    """Where the files live, which is never inside a Git checkout."""
    cache = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    chosen = Path(os.environ.get("RSL_STANDARDS_DIR") or cache / "rsl" / "standards").resolve()
    for folder in (chosen, *chosen.parents):
        # A linked worktree has a .git file; a clone has a .git folder with a HEAD in it.
        if (folder / ".git").is_file() or (folder / ".git" / "HEAD").exists():
            raise Problem(f"{chosen} is inside the Git checkout {folder}, and standards must not be "
                          "committed. Set RSL_STANDARDS_DIR to a folder outside it")
    return chosen


def present(document, folder):
    """Whether the file is here and, for an open document, is the pinned bytes."""
    path = folder / document["file"]
    if not path.is_file():
        return False
    pinned = document.get("sha256")
    return pinned is None or hashlib.sha256(path.read_bytes()).hexdigest() == pinned


def status(document, folder):
    """One phrase: whether the file is here, and if not, how to get it."""
    if document["access"] != "open":
        if present(document, folder):
            return "here (your copy; edition not checked)"
        if document["access"] == "manual":
            return f"obtain a copy from {document['url']}"
        return f"must be bought: {document['url']}"
    if present(document, folder):
        return "here"
    if (folder / document["file"]).exists():
        return "here, but not the pinned bytes: fetch it again"
    return "free: run `scripts/standards.py fetch`"


class HttpsOnly(urllib.request.HTTPRedirectHandler):
    """Refuses to follow a redirect that leaves https."""

    def redirect_request(self, request, reply, code, message, headers, url):
        if urllib.parse.urlsplit(url).scheme != "https":
            raise Problem(f"{request.full_url} redirects to an address that is not https: {url}")
        return super().redirect_request(request, reply, code, message, headers, url)


def body(reply):
    """All the bytes of a reply, or Problem if it is too long or was cut short."""
    data = reply.read(MAX_BYTES + 1)
    if len(data) > MAX_BYTES:
        raise Problem(f"the reply is larger than {MAX_BYTES} bytes")
    expected = reply.headers.get("Content-Length")
    if expected is not None and len(data) != int(expected):
        raise Problem(f"the download was cut short: {len(data)} of {expected} bytes. Try again")
    return data


def download(url):
    """The bytes at an https address."""
    # Some publishers refuse Python's default name, which says nothing about what is asking.
    request = urllib.request.Request(url, headers={"User-Agent": "standards-fetch/1.0"})
    with urllib.request.build_opener(HttpsOnly).open(request, timeout=60) as reply:
        return body(reply)


def fetch(document, folder, get=None):
    """Store one open document, or raise Problem saying why it is not available."""
    if document["access"] != "open":
        action = "buy a copy" if document["access"] == "paid" else "obtain a copy"
        raise Problem(f"{action} from {document['url']}, "
                      f"then save it as {folder / document['file']}")
    try:
        data = (get or download)(document["url"])
    except urllib.error.HTTPError as error:
        account = ". The publisher may now ask for an account" if error.code in (401, 403) else ""
        raise Problem(f"{document['url']} answered {error.code} {error.reason}{account}") from error
    except (OSError, http.client.HTTPException) as error:
        raise Problem(f"could not download {document['url']}: {error}") from error
    if hashlib.sha256(data).hexdigest() != document["sha256"]:
        start = data[:1024].lower()
        is_page = b"<!doctype html" in start or b"<html" in start
        if is_page and not document["file"].endswith(".html"):
            raise Problem(f"{document['url']} sent a web page, not the document. "
                          "The publisher may now ask for an account")
        raise Problem(f"{document['url']} no longer serves the pinned edition. "
                      "Nothing was stored")
    try:
        save(data, folder / document["file"])
    except OSError as error:
        raise Problem(f"could not save {folder / document['file']}: {error}") from error


def save(data, path):
    """Write a file that is either complete or absent, even if two fetches run at once."""
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=path.parent, prefix=".part-") as staging:
        partial = Path(staging) / path.name
        partial.write_bytes(data)
        partial.replace(path)


def attempt(document, folder):
    """What went wrong fetching one document, or None."""
    try:
        fetch(document, folder)
    except Problem as problem:
        return f"not fetched: {problem}"
    return None


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("command", nargs="?", choices=["list", "fetch"], default="list")
    parser.add_argument("id", nargs="*")
    args = parser.parse_args(argv)
    documents = load(ROOT / "standards.toml")
    folder = store()
    unknown = set(args.id) - {document["id"] for document in documents}
    if unknown:
        raise Problem(f"not in standards.toml: {', '.join(sorted(unknown))}")
    chosen = [d for d in documents if not args.id or d["id"] in args.id]

    problems = {}
    if args.command == "fetch":
        # Only a named request for a missing personal copy should fail.
        wanted = [d for d in chosen if (args.id or d["access"] == "open")
                  and not present(d, folder)]
        with ThreadPoolExecutor(max_workers=4) as pool:
            results = zip(wanted, pool.map(lambda d: attempt(d, folder), wanted))
        problems = {document["id"]: problem for document, problem in results if problem}

    print(f"Files: {folder}\n")
    for document in chosen:
        state = problems.get(document["id"]) or status(document, folder)
        print(f"{document['file']:<28} {document['title']}\n{'':<28} {state}")
        if "note" in document:
            print(f"{'':<28} {document['note']}")
    if problems:
        print(f"\nnot fetched: {', '.join(problems)}", file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Problem as problem:
        sys.exit(f"error: {problem}")
