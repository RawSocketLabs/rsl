#!/usr/bin/env python3
"""Rewrite a header-stripped Matroska file's frames from its source: refill.py <source> <stripped>

mkvmerge 104.0 lays out the stripped file correctly but fills every frame with unrelated bytes of
the right length. This puts the source's frames, less the stripped prefix, into the same places.
"""

from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent


def dump(path):
    """The stripped prefix, and (offset, size) of every frame of a one-track file."""
    text = subprocess.run([sys.executable, HERE / "raw_dump.py", path],
                          capture_output=True, text=True, check=True).stdout
    track, *samples = [line.split(" ") for line in text.splitlines()]
    prefix = next(field for field in track if field.startswith("prefix="))
    return bytes.fromhex(prefix[7:]), [(int(row[6]), int(row[7])) for row in samples]


source, stripped = Path(sys.argv[1]), Path(sys.argv[2])
_, frames = dump(source)
prefix, slots = dump(stripped)
whole, data = source.read_bytes(), bytearray(stripped.read_bytes())
for (at, size), (slot, room) in zip(frames, slots, strict=True):
    frame = whole[at : at + size]
    if not frame.startswith(prefix) or size - len(prefix) != room:
        sys.exit(f"frame at {at} does not fit the slot at {slot}")
    data[slot : slot + room] = frame[len(prefix) :]
stripped.write_bytes(data)
