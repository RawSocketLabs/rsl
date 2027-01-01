#!/usr/bin/env -S uv run --quiet --script
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Compare media-av1 with the picture checksums in AOMedia's Argon AV1 archive.

    cargo build --release -p media-av1 --example decode
    media/scripts/av1argon.py target/release/examples/decode "$TMPDIR/argon.zip" --jobs 4

Read the original zip in place. Only the selected streams and checksums are read.
The decoder writes raw samples into a pipe, so even the stress streams need only
space for the compressed input. Each worker has a separate decoder memory budget.
"""

import argparse
import fnmatch
import hashlib
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path


def suite(group):
    if group == "profile_switching" or re.fullmatch(r"profile[012]_(core|not_annexb)", group):
        return "core"
    if re.fullmatch(r"profile[012]_(core|not_annexb)_special", group):
        return "special"
    if re.fullmatch(r"profile[012]_stress", group):
        return "stress"
    if re.fullmatch(r"profile[012]_large_scale_tile(_special)?", group):
        return "tiles"
    return None


def cases(archive, options):
    for stream in archive.infolist():
        parts = stream.filename.split("/")
        if len(parts) != 4 or parts[2] != "streams" or not parts[3].endswith(".obu"):
            continue
        root, group, _, filename = parts
        category = suite(group)
        if not category or options.suite not in ("all", category):
            continue
        name = group + "/" + filename
        if fnmatch.fnmatchcase(name, options.match):
            yield name, stream, f"{root}/{group}/md5_ref/{filename[:-4]}.md5"


def check(archive, options, name, stream, reference):
    # Argon 6.2 uses operating point zero, all spatial layers, film grain and planar samples.
    tiles = "_large_scale_tile" in name
    memory = options.memory or (8 if tiles else 4) << 30
    command = [options.decoder, "--all-layers", "--memory", str(memory)]
    if "not_annexb" not in name:
        command.append("--annex-b")
    if tiles:
        command.append("--argon-tiles")
    checksum = archive.getinfo(reference)
    if checksum.file_size > 4096 or stream.file_size > 128 << 20:
        return "unexpectedly large archive entry"
    fields = archive.read(checksum).split()
    if not fields or not re.fullmatch(rb"[0-9a-fA-F]{32}", fields[0]):
        return "invalid reference checksum"
    expected = fields[0].decode().lower()

    # No archive name is used as a local path, and no archive program is run.
    with tempfile.TemporaryDirectory() as work, tempfile.TemporaryFile() as errors:
        path = Path(work) / "input.obu"
        with archive.open(stream) as source, path.open("wb") as dest:
            shutil.copyfileobj(source, dest)
        with subprocess.Popen([*command, path, "-"], stdout=subprocess.PIPE, stderr=errors) as child:
            actual = hashlib.file_digest(child.stdout, lambda: hashlib.md5(usedforsecurity=False)).hexdigest()
        errors.seek(0)
        problem = errors.read(512).decode(errors="replace").strip()
        if child.returncode:
            return f"decoder exited with {child.returncode} {problem}"
        if problem:
            return problem
        if actual != expected:
            return f"expected {expected}, got {actual}"
        return None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("decoder", type=Path)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--suite", choices=("core", "special", "stress", "tiles", "all"), default="core")
    parser.add_argument("--match", default="*", help="glob for a case such as profile2_core/test15351.obu")
    parser.add_argument("--jobs", type=int, default=1, help="decoders to run at a time")
    parser.add_argument("--memory", type=int, help="bytes per worker, default 4 GiB plus 4 GiB for tile anchors")
    options = parser.parse_args()
    if options.jobs < 1 or (options.memory is not None and options.memory < 1):
        parser.error("jobs and memory must be positive")
    options.decoder = options.decoder.resolve()
    if not options.decoder.is_file():
        parser.error(f"decoder not found at {options.decoder}")

    failures = 0
    with zipfile.ZipFile(options.archive) as archive:
        chosen = list(cases(archive, options))
        if not chosen:
            parser.error("no matching streams")
        print(f"Checking {len(chosen)} streams", flush=True)
        with ThreadPoolExecutor(options.jobs) as pool:
            names = {pool.submit(check, archive, options, *case): case[0] for case in chosen}
            for count, task in enumerate(as_completed(names), 1):
                try:
                    problem = task.result()
                except (KeyError, OSError, zipfile.BadZipFile) as error:
                    problem = str(error)
                if problem:
                    print(names[task], problem, file=sys.stderr, flush=True)
                    failures += 1
                if count % 100 == 0 or count == len(chosen):
                    print(f"{count} checked, {failures} failed", flush=True)
    return int(failures != 0)


if __name__ == "__main__":
    sys.exit(main())
