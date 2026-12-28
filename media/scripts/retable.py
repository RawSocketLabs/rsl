#!/usr/bin/env python3
"""Rewrite an MP4 or MOV file's sample tables in a form ffmpeg reads but never writes.

retable.py compact <source> <result>    `stz2` with the narrowest field that fits, and `co64`
retable.py classic <source> <result>    sound as QuickTime counted it: a sample per audio frame,
                                        each of size 1, with the real size in the sample entry

`moov` must come last, so that its new length moves nothing.
"""

from pathlib import Path
import struct
import sys

PARENTS = {b"moov", b"trak", b"mdia", b"minf", b"stbl"}


def full_box(kind, form, *values):
    body = struct.pack(f">I{form}", 0, *values)
    return struct.pack(">I4s", len(body) + 8, kind) + body


def small_sizes(body):
    fixed, count = struct.unpack_from(">II", body, 4)
    sizes = [fixed] * count if fixed else struct.unpack_from(f">{count}I", body, 12)
    width = next(width for width in (4, 8, 16) if max(sizes) < 1 << width)
    digits = "".join(f"{size:0{width // 4}x}" for size in sizes)
    packed = bytes.fromhex(digits + "0" * (len(digits) % 2))
    return full_box(b"stz2", f"II{len(packed)}s", width, count, packed)


def wide_offsets(body):
    count, *offsets = struct.unpack(f">{len(body) // 4 - 1}I", body[4:])
    return full_box(b"co64", f"I{count}Q", count, *offsets)


def one_tick_each(body):
    """`stts` with a single row, whose duration becomes a count."""
    _, count, duration = struct.unpack(">3I", body[4:])
    return full_box(b"stts", "3I", 1, count * duration, 1)


def more_to_a_chunk(times):
    def rewrite(body):
        count, *rows = struct.unpack(f">{len(body) // 4 - 1}I", body[4:])
        rows[1::3] = [per_chunk * times for per_chunk in rows[1::3]]
        return full_box(b"stsc", f"I{len(rows)}I", count, *rows)
    return rewrite


def size_one(times):
    return lambda body: full_box(b"stsz", "II", 1, struct.unpack_from(">I", body, 8)[0] * times)


def sized_entry(size):
    """`stsd` whose version 1 sound entry, if it is one, says how many bytes a coded block has."""
    def rewrite(body):
        body = bytearray(body)
        if body[8 + 17] == 1:
            struct.pack_into(">h", body, 8 + 28, -1)  # Not redefined: the tables count audio frames.
            struct.pack_into(">II", body, 8 + 40, size, size)
        return struct.pack(">I4s", len(body) + 8, b"stsd") + body
    return rewrite


def rewrite(data, forms):
    out, at = b"", 0
    while at < len(data):
        size, kind = struct.unpack_from(">I4s", data, at)
        body = data[at + 8 : at + size]
        if kind in PARENTS:
            inner = rewrite(body, forms)
            out += struct.pack(">I4s", len(inner) + 8, kind) + inner
        else:
            out += forms[kind](body) if kind in forms else data[at : at + size]
        at += size
    return out


form, source, result = sys.argv[1:]
data = Path(source).read_bytes()
moov = data.rindex(b"moov") - 4
if moov + struct.unpack_from(">I", data, moov)[0] != len(data):
    sys.exit("moov is not the last box")
if form == "compact":
    forms = {b"stsz": small_sizes, b"stco": wide_offsets}
else:
    ticks = struct.unpack_from(">I", data, data.index(b"stts", moov) + 16)[0]
    size = struct.unpack_from(">I", data, data.index(b"stsz", moov) + 8)[0]
    forms = {b"stsd": sized_entry(size), b"stts": one_tick_each,
             b"stsc": more_to_a_chunk(ticks), b"stsz": size_one(ticks)}
Path(result).write_bytes(data[:moov] + rewrite(data[moov:], forms))
