#!/usr/bin/env python3
"""Print the timing fields an MP4 or Matroska file stores, with no player policy applied.

Output, one record per line:
  track <n> <clock ticks per second> [<key>=<value>...]
  edit <n> <media start | -> <duration> <ticks per second of that duration> <speed>  (MP4 only)
  sample <n> <pts | -> <dts | -> <duration | -> <key 0|1> <offset> <size> <discard>

Uncompressed sound in MP4 has a sample per audio frame. A line here is a run of up to 1024 of them
from one chunk, as ffmpeg reads it. Old QuickTime files count IMA ADPCM that way too, though it is
coded in blocks; there a line is one block.

Matroska times are nanoseconds, (cluster + block) * TimestampScale (RFC 9559 section 11.2),
before CodecDelay is subtracted. A laced block stores one time for all its frames; the frames
after the first are given `frame` more each, or "-" when the track declares no frame duration.
The block's own duration covers all of them, so each prints "-"; its padding goes to the last frame,
or to the first when negative.
"""

import struct
import sys


def boxes(data, at, end):
    while at + 8 <= end:
        size, kind = struct.unpack_from(">I4s", data, at)
        head = 8
        if size == 1:
            size, head = struct.unpack_from(">Q", data, at + 8)[0], 16
        size = size or end - at
        yield kind.decode("latin-1"), at + head, at + size
        at += size


def version_0(data, span):
    """The start of a full box, whose fields sit elsewhere in version 1."""
    if data[span[0]] != 0:
        sys.exit("version 1 header or edit list: not supported by this dump")
    return span[0]


def find(data, span, *path):
    for want in path:
        span = next(((s, e) for k, s, e in boxes(data, *span) if k == want), None)
        if span is None:
            return None
    return span


def table(data, span, row, first=8):
    """Rows of a full box whose 32-bit entry count sits just before `first`."""
    if span is None:
        return []
    count = struct.unpack_from(">I", data, span[0] + first - 4)[0]
    step = struct.calcsize(row)
    return [struct.unpack_from(row, data, span[0] + first + i * step) for i in range(count)]


PCM = {"raw ", "twos", "sowt", "in24", "in32", "fl32", "fl64", "ulaw", "alaw", "lpcm", "ipcm", "fpcm"}
# Bytes in a value, for the codecs that fix it whatever the sample entry says.
WIDTHS = {"ulaw": 1, "alaw": 1, "in24": 3, "in32": 4, "fl32": 4, "fl64": 8}


def sizes_of(data, stbl):
    """Size of every sample, from either kind of size box."""
    if box := find(data, stbl, "stsz"):
        fixed, count = struct.unpack_from(">II", data, box[0] + 4)
        return [fixed] * count if fixed else [s for (s,) in table(data, box, ">I", 12)]
    box = find(data, stbl, "stz2")
    width, count = struct.unpack_from(">II", data, box[0] + 4)
    digits, step = data[box[0] + 12 : box[1]].hex(), width // 4
    return [int(digits[i * step : (i + 1) * step], 16) for i in range(count)]


def unit(data, stbl, sizes):
    """For sound that is one sample per audio frame: frames in a unit, its bytes, units in a line."""
    entry, _ = find(data, stbl, "stsd")
    start = entry + 8
    codec, version = data[start + 4 : start + 8].decode("latin-1"), data[start + 17]
    channels, bits = struct.unpack_from(">HH", data, start + 24)
    if len(set(sizes)) != 1 or codec not in PCM | {"ima4"}:
        return None
    if sizes[0] > 1:
        return (1, sizes[0], 1024) if codec in PCM else None
    # Old QuickTime files give every sample size 1, and the real size in the sample entry, or else
    # it follows from the codec.
    if version == 1:
        frames, _, size = struct.unpack_from(">III", data, start + 36)
        if frames and size:
            return frames, size, 1024 if frames == 1 else 1
    return 1, channels * (WIDTHS.get(codec) or bits // 8), 1024


def mp4(data):
    moov = find(data, (0, len(data)), "moov")
    movie_rate = struct.unpack_from(">I", data, version_0(data, find(data, moov, "mvhd")) + 12)[0]
    tracks = [(s, e) for k, s, e in boxes(data, *moov) if k == "trak"]
    for n, trak in enumerate(tracks):
        rate = struct.unpack_from(">I", data, version_0(data, find(data, trak, "mdia", "mdhd")) + 12)[0]
        stbl = find(data, trak, "mdia", "minf", "stbl")
        print(f"track {n} {rate}")
        edits = find(data, trak, "edts", "elst")
        if edits:
            version_0(data, edits)
        for duration, start, speed in table(data, edits, ">IiI"):
            print("edit", n, "-" if start == -1 else start, duration, movie_rate, speed / 65536)

        durations = [d for c, d in table(data, find(data, stbl, "stts"), ">II") for _ in range(c)]
        shifts = [o for c, o in table(data, find(data, stbl, "ctts"), ">Ii") for _ in range(c)]
        sync_box = find(data, stbl, "stss")
        sync = {i for (i,) in table(data, sync_box, ">I")}

        sizes = sizes_of(data, stbl)
        packed = unit(data, stbl, sizes)

        # Walk the chunks to find where each sample's bytes start.
        chunks = [o for (o,) in table(data, find(data, stbl, "stco"), ">I")]
        chunks = chunks or [o for (o,) in table(data, find(data, stbl, "co64"), ">Q")]
        runs = table(data, find(data, stbl, "stsc"), ">III")
        offsets, lines = [], []
        for chunk, base in enumerate(chunks, 1):
            per_chunk = next(per for first, per, _ in reversed(runs) if first <= chunk)
            if packed:
                frames, size, most = packed
                for first in range(0, per_chunk, frames * most):
                    count = min(frames * most, per_chunk - first)
                    lines.append((count, base, count // frames * size))
                    base += lines[-1][2]
                continue
            for _ in range(per_chunk):
                offsets.append(base)
                base += sizes[len(offsets) - 1]

        dts = 0
        first = 0
        for count, at, size in lines:
            lasts = sum(durations[first : first + count])
            print("sample", n, dts, dts, lasts, 1, at, size, 0)
            first, dts = first + count, dts + lasts
        for i, duration in enumerate([] if packed else durations):
            pts = dts + (shifts[i] if shifts else 0)
            key = int(sync_box is None or i + 1 in sync)
            print("sample", n, pts, dts, duration, key, offsets[i], sizes[i], 0)
            dts += duration

        fragments(data, n, trak, moov)


def fragments(data, n, trak, moov):
    """Samples of one track that sit in movie fragments, whose data offsets start at the moof."""
    ident = struct.unpack_from(">I", data, find(data, trak, "tkhd")[0] + 12)[0]
    extends = find(data, moov, "mvex")
    defaults = next(
        (struct.unpack_from(">4I", data, s + 8) for k, s, _ in boxes(data, *(extends or (0, 0)))
         if k == "trex" and struct.unpack_from(">I", data, s + 4)[0] == ident),
        (1, 0, 0, 0),
    )
    for kind, start, end in boxes(data, 0, len(data)):
        if kind != "moof":
            continue
        for part, s, e in boxes(data, start, end):
            header = find(data, (s, e), "tfhd") if part == "traf" else None
            if header is None or struct.unpack_from(">I", data, header[0] + 4)[0] != ident:
                continue
            flags = struct.unpack_from(">I", data, header[0])[0] & 0xFFFFFF
            if not flags & 0x20000:
                sys.exit("fragment without default-base-is-moof: not supported by this dump")
            at, fields = header[0] + 8, list(defaults[1:])
            for bit, slot in ((2, None), (8, 0), (0x10, 1), (0x20, 2)):
                if flags & bit:
                    if slot is not None:
                        fields[slot] = struct.unpack_from(">I", data, at)[0]
                    at += 4
            time_box = find(data, (s, e), "tfdt")[0]
            dts = struct.unpack_from(">Q" if data[time_box] else ">I", data, time_box + 4)[0]
            for run, at, _ in boxes(data, s, e):
                if run == "trun":
                    dts = track_run(data, n, at, start - 8, dts, *fields)


def track_run(data, n, at, moof, dts, duration, size, flags):
    """Print one run of samples and return the decode time after it."""
    has, count, offset = struct.unpack_from(">IIi", data, at)
    if not has & 1:
        sys.exit("track run without a data offset: not supported by this dump")
    at, place = at + 12, moof + offset
    first_flags = None
    if has & 4:
        first_flags = struct.unpack_from(">I", data, at)[0]
        at += 4
    for i in range(count):
        row = [duration, size, flags, 0]
        for slot, bit in enumerate((0x100, 0x200, 0x400, 0x800)):
            if has & bit:
                row[slot] = struct.unpack_from(">i" if slot == 3 else ">I", data, at)[0]
                at += 4
        if i == 0 and first_flags is not None:
            row[2] = first_flags
        key = int(not row[2] & 0x10000)
        print("sample", n, dts + row[3], dts, row[0], key, place, row[1], 0)
        dts, place = dts + row[0], place + row[1]
    return dts


def lace(data, at, end, kind):
    """(offset, size) of each frame in a block body (RFC 9559 section 10.3)."""
    if kind == 0:
        return [(at, end - at)]
    count, at = data[at] + 1, at + 1
    sizes = []
    if kind == 2:  # fixed
        sizes = [(end - at) // count] * (count - 1)
    while len(sizes) < count - 1:
        if kind == 1:  # Xiph
            size = 0
            while data[at] == 255:
                size, at = size + 255, at + 1
            size, at = size + data[at], at + 1
        else:  # EBML: the first size, then signed differences
            size, after = vint(data, at)
            if sizes:
                size += sizes[-1] - ((1 << 7 * (after - at) - 1) - 1)
            at = after
        sizes.append(size)
    frames = []
    for size in sizes:
        frames.append((at, size))
        at += size
    return frames + [(at, end - at)]


def vint(data, at, keep_marker=False):
    first = data[at]
    width = 9 - first.bit_length()
    value = int.from_bytes(data[at : at + width], "big")
    return (value if keep_marker else value & ((1 << 7 * width) - 1)), at + width


def elements(data, at, end):
    while at < end:
        ident, size_at = vint(data, at, True)
        size, body = vint(data, size_at)
        unknown = size == (1 << 7 * (body - size_at)) - 1
        stop = end if unknown else body + size
        yield ident, body, stop
        at = stop


def unsized(data, body):
    """Whether the element whose body starts here has all size bits set (RFC 8794 section 6.2)."""
    return any(data[body - w : body] == bytes([(1 << 9 - w) - 1]) + b"\xff" * (w - 1)
               for w in range(1, 9))


def stripped(data, field):
    """Hex of the bytes removed from the start of every frame (ContentCompAlgo 3)."""
    span = field.get(0x6D80)
    for ident in (0x6240, 0x5034):  # ContentEncoding, ContentCompression
        if span is None:
            return ""
        span = {i: (s, e) for i, s, e in elements(data, *span)}.get(ident)
    found = {i: data[s:e] for i, s, e in elements(data, *span)}
    if found.get(0x4254) != b"\x03":
        sys.exit("compressed track: not supported by this dump")
    return found[0x4255].hex()


def mkv(data):
    def number(span, signed=False):
        return int.from_bytes(data[slice(*span)], "big", signed=signed)

    segment = next((s, e) for i, s, e in elements(data, 0, len(data)) if i == 0x18538067)
    scale, index, frame_time = 1_000_000, {}, {}
    # Info and Tracks may come after the Clusters, whose times need them.
    order = [0x1549A966, 0x1654AE6B, 0x1F43B675]
    known = [e for e in elements(data, *segment) if e[0] in order]
    for ident, start, end in sorted(known, key=lambda e: order.index(e[0])):
        children = {}
        if ident == 0x1549A966:  # Info
            children = {i: (s, e) for i, s, e in elements(data, start, end)}
            scale = number(children[0x2AD7B1]) if 0x2AD7B1 in children else scale
        elif ident == 0x1654AE6B:  # Tracks
            entries = [(s, e) for i, s, e in elements(data, start, end) if i == 0xAE]
            for n, entry in enumerate(entries):
                field = {i: (s, e) for i, s, e in elements(data, *entry)}
                get = lambda i: number(field[i]) if i in field else 0
                if 0x23314F in field:
                    sys.exit("TrackTimestampScale: not supported by this dump")
                index[get(0xD7)], frame_time[n] = n, get(0x23E383)
                print(
                    f"track {n} 1000000000 grain={scale} delay={get(0x56AA)} "
                    f"preroll={get(0x56BB)} frame={get(0x23E383)} prefix={stripped(data, field)}"
                )
        elif ident == 0x1F43B675:  # Cluster
            if end == segment[1] and unsized(data, start):
                sys.exit("cluster of unknown size: not supported by this dump")
            base = 0
            for i, s, e in elements(data, start, end):
                if i == 0xE7:
                    base = number((s, e))
                elif i in (0xA3, 0xA0):  # SimpleBlock, BlockGroup
                    group = {k: (p, q) for k, p, q in elements(data, s, e)} if i == 0xA0 else {}
                    s, e = group.get(0xA1, (s, e))
                    track, at = vint(data, s)
                    relative, flags = struct.unpack_from(">hB", data, at)
                    key = int(0xFB not in group if group else bool(flags & 0x80))
                    duration = number(group[0x9B]) * scale if 0x9B in group else "-"
                    discard = number(group[0x75A2], True) if 0x75A2 in group else 0
                    n, pts = index[track], (base + relative) * scale
                    frames = lace(data, at + 3, e, flags >> 1 & 3)
                    padded = 0 if discard < 0 else len(frames) - 1
                    for i, (place, size) in enumerate(frames):
                        when = pts + i * frame_time[n] if i == 0 or frame_time[n] else "-"
                        lasts = duration if len(frames) == 1 else "-"
                        drop = discard if i == padded else 0
                        print("sample", n, when, "-", lasts, key, place, size, drop)


contents = open(sys.argv[1], "rb").read()
(mkv if contents[:4] == b"\x1aE\xdf\xa3" else mp4)(contents)
