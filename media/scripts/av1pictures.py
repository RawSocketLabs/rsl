#!/usr/bin/env python3
"""Compare the pictures of media-av1 with those of dav1d, sample by sample.

    python3 -B media/scripts/av1pictures.py target/release/examples/decode FOLDER [--filters N] [--random COUNT] [--seed N] [STREAM...]
    python3 -B media/scripts/av1pictures.py --clip FILE SEED...

FOLDER is a new folder to work in. A STREAM is a list of units (.obu), as `ffmpeg -c:v copy` makes one.

With `--random`, it makes streams of small keyframes. Add `--filtered` to allow every filter and upscaling, also when
making a clip. These frames have at least 16 coded samples in each direction (Annex A). The bytes of their tiles
are random as well: all of them mean something, only the mark at the end of each tile is not there. Streams that
turn out wrong stay in the folder. About one in a thousand does so, with 12 bits: its values are larger than the standard
allows, and sums of them then lose their highest bits, which happens in other places in dav1d.

With `--clip`, it writes some of the random streams one after another into a file for the crate's own tests, and prints the
checksum of their pictures.

This is plain python3, without uv, as it only uses the standard library and the libdav1d of the system, which it loads with
ctypes. dav1d runs without its assembler code, on one thread, applying any film grain at display time.
"""

import argparse
import concurrent.futures
import ctypes
import pathlib
import random
import subprocess
import sys
import tempfile
import zlib
from ctypes import POINTER, Structure, byref, c_int, c_int64, c_size_t, c_ssize_t, c_uint, c_uint8, c_void_p

import av1check

AGAIN = -11

# What the headers of random streams are limited to.
CHOICES = {
    "seq_profile": range(3),
    "operating_points_cnt_minus_1": [0],
    "operating_point_idc": [0],
    "frame_width_bits_minus_1": [8],
    "frame_height_bits_minus_1": [8],
    "max_frame_width_minus_1": range(300),
    "max_frame_height_minus_1": range(200),
    "frame_type": [av1check.KEY],
    "show_frame": [1],
    "allow_intrabc": [0],
    "tile_size_bytes_minus_1": [2, 3],
    "film_grain_params_present": [0],
}

PLAIN = CHOICES | {
    "enable_superres": [0],
    "loop_filter_level": [0],
    "enable_cdef": [0],
    "enable_restoration": [0],
}


class Pair(Structure):
    _fields_ = [("cookie", c_void_p), ("first", c_void_p)]


class Settings(Structure):
    _fields_ = [
        *((name, c_int) for name in ("threads", "delay", "grain", "point", "all_layers")),
        ("limit", c_uint),
        ("allocator", c_void_p * 3),
        ("logger", Pair),
        *((name, c_int) for name in ("strict", "invisible", "filters", "kind")),
        ("reserved", c_uint8 * 16),
    ]


class Properties(Structure):
    _fields_ = [
        ("time", c_int64),
        ("duration", c_int64),
        ("offset", c_int64),
        ("size", c_size_t),
        ("user", c_void_p * 2),
    ]


class Data(Structure):
    _fields_ = [("data", c_void_p), ("size", c_size_t), ("ref", c_void_p), ("properties", Properties)]


class Picture(Structure):
    _fields_ = [
        ("headers", c_void_p * 2),
        ("data", c_void_p * 3),
        ("stride", c_ssize_t * 2),
        *((name, c_int) for name in ("width", "height", "layout", "bits")),
        ("properties", Properties),
        # More than there is after this in any version so far.
        ("rest", c_uint8 * 512),
    ]


def library():
    dav1d = ctypes.CDLL("libdav1d.so.7")
    dav1d.dav1d_data_create.restype = c_void_p
    dav1d.dav1d_data_create.argtypes = [POINTER(Data), c_size_t]
    dav1d.dav1d_set_cpu_flags_mask.argtypes = [c_uint]
    dav1d.dav1d_set_cpu_flags_mask(0)
    return dav1d


def planes(picture):
    """The samples of a picture, one plane after the other."""
    size = 1 if picture.bits == 8 else 2
    # Layouts: gray, 4:2:0, 4:2:2 and 4:4:4.
    across, down = picture.layout in (1, 2), picture.layout == 1
    out = []
    for plane in range(3 if picture.layout else 1):
        width = (picture.width + across) >> across if plane else picture.width
        height = (picture.height + down) >> down if plane else picture.height
        stride = picture.stride[min(plane, 1)]
        out += [ctypes.string_at(picture.data[plane] + row * stride, width * size) for row in range(height)]
    return b"".join(out)


def expected(stream, filters):
    """What dav1d makes of a stream: its pictures, and how many times it refused something."""
    dav1d = library()
    settings = Settings()
    dav1d.dav1d_default_settings(byref(settings))
    settings.threads = settings.delay = 1
    settings.grain = 1
    settings.all_layers = 0
    settings.filters = filters
    settings.logger = Pair()
    context = c_void_p()
    data = Data()
    pictures, errors = [], 0

    def take():
        nonlocal errors
        while True:
            picture = Picture()
            result = dav1d.dav1d_get_picture(context, byref(picture))
            if result == AGAIN:
                return
            if result:
                errors += 1
                # The same data can't be tried again for ever.
                if errors > 1000:
                    return
                continue
            try:
                pictures.append(planes(picture))
            finally:
                dav1d.dav1d_picture_unref(byref(picture))

    result = dav1d.dav1d_open(byref(context), byref(settings))
    if result:
        raise RuntimeError(f"dav1d_open returned {result}")
    try:
        if stream:
            target = dav1d.dav1d_data_create(byref(data), len(stream))
            if not target:
                raise MemoryError("dav1d_data_create")
            ctypes.memmove(target, stream, len(stream))
        while data.size:
            result = dav1d.dav1d_send_data(context, byref(data))
            if result not in (0, AGAIN):
                errors += 1
                break
            take()
        take()
        return pictures, errors
    finally:
        if data.ref:
            dav1d.dav1d_data_unref(byref(data))
        dav1d.dav1d_close(byref(context))


class Made(av1check.Made):
    """Random headers within these limits."""

    def __init__(self, rng, filtered):
        super().__init__(rng, True)
        self.limits = CHOICES if filtered else PLAIN

    def take(self, count, name, choices):
        return super().take(count, name, self.limits.get(name, choices))


def random_stream(rng, most=1 << 30, filtered=False):
    """A sequence and some keyframes, and whether they are in 4:2:2. No tile has more than `most` bytes."""
    model = av1check.Model()
    stream = av1check.pack(av1check.DELIMITER, None, "")
    kinds = [av1check.SEQUENCE] + [av1check.FRAME] * rng.randrange(1, 4)
    for kind in kinds:
        while True:
            attempt, reader = model.copy(), av1check.Reader(Made(rng, filtered))
            try:
                attempt.unit(reader, kind, None)
                if filtered:
                    # Even the sequence limit must allow a frame at the minimum coded size.
                    if kind == av1check.SEQUENCE:
                        if min(attempt.sequence.width, attempt.sequence.height) < 16:
                            continue
                    elif min(attempt.slots[0].FrameWidth, attempt.slots[0].FrameHeight) < 16:
                        continue
                # With fewer segments, random blocks may belong to one that there isn't. dav1d takes such for the first segment.
                if kind == av1check.SEQUENCE or not attempt.slots[0].segmentation or any(attempt.slots[0].features[7]):
                    break
            except av1check.Bad:
                pass
        model, tail = attempt, b""
        if kind == av1check.FRAME:
            frame = model.slots[0]
            # More than it takes, so that no tile ends too early.
            size = 200 + 3 * frame.FrameWidth * frame.FrameHeight
            for number in range(frame.count):
                if number + 1 < frame.count:
                    tail += (min(size, most) - 1).to_bytes(frame.size_bytes, "little")
                tail += rng.randbytes(size)[:most]
        stream += av1check.pack(kind, None, reader.source.bits, tail)
    return stream, (model.sequence.ssx, model.sequence.ssy) == (1, 0)


def check_random(program, folder, filters, seed, filtered):
    """The same as `check` for the random stream of a seed."""
    path = folder / f"{seed}.obu"
    stream, is_yuv422 = random_stream(random.Random(seed), filtered=filtered)
    path.write_bytes(stream)
    wrong, count = check(program, folder, filters, path, True)
    if is_yuv422 and wrong and wrong.startswith("dav1d refused"):
        # Not every partition is possible there, and random tiles have any.
        wrong = None
    if not wrong:
        path.unlink()
    return wrong, count


def check(program, folder, filters, path, is_random=False):
    """What is wrong with a stream, if anything, and how many pictures were compared."""
    with tempfile.TemporaryDirectory(dir=folder) as temporary:
        out = pathlib.Path(temporary) / "picture.yuv"
        run = subprocess.run([program, path, out], capture_output=True, text=True, timeout=300)
        if run.returncode:
            return f"exit {run.returncode}: {run.stderr[-300:]}", 0
        ours = out.read_bytes()
    pictures, errors = expected(path.read_bytes(), filters)
    theirs = b"".join(pictures)
    if errors:
        return f"dav1d refused something {errors} times; ours: {run.stderr.strip() or 'nothing'}", 0
    # The mark at the end of a tile is missing in random ones.
    damage = [line for line in run.stderr.splitlines() if not is_random or not line.endswith(("trailing_bit", "is damaged"))]
    if damage:
        return " ".join(damage), 0
    if ours == theirs:
        return None, len(pictures)
    if len(ours) != len(theirs):
        return f"{len(ours)} bytes instead of {len(theirs)} in {len(pictures)} pictures", 0
    first = next(at for at, (a, b) in enumerate(zip(ours, theirs)) if a != b)
    size = len(pictures[0])
    count = sum(a != b for a, b in zip(ours, theirs))
    return f"{count} bytes differ, the first at {first % size} of {size} in picture {first // size}", 0


def shortest(seed, filtered=False):
    """The random stream of a seed with tiles that are as short as they can be without a change to the pictures."""
    make = lambda most: random_stream(random.Random(seed), most, filtered)[0]
    whole = expected(make(1 << 30), 7)
    if whole[1] or not whole[0]:
        raise ValueError(f"dav1d refuses seed {seed}")
    few, enough = 1, 1 << 20
    while few < enough:
        middle = (few + enough) // 2
        if expected(make(middle), 7) == whole:
            enough = middle
        else:
            few = middle + 1
    # dav1d goes on without an error after the last byte, and may guess right.
    return make(enough + 16)


def make_clip(path, *seeds, filtered=False):
    """Writes a file of random streams, and prints the checksum of their pictures."""
    streams = [shortest(int(seed), filtered) for seed in seeds]
    pathlib.Path(path).write_bytes(b"".join(streams))
    print(checksum(streams, 7))


def checksum(streams, filters):
    """How many pictures dav1d makes of some streams, and the CRC-32 of all their samples."""
    pictures = [picture for stream in streams for picture in expected(stream, filters)[0]]
    return f"{len(pictures)} pictures, CRC-32 0x{zlib.crc32(b''.join(pictures)):08X}"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("program", type=pathlib.Path, nargs="?")
    parser.add_argument("folder", type=pathlib.Path, nargs="?")
    parser.add_argument("streams", type=pathlib.Path, nargs="*")
    parser.add_argument("--filters", type=int, default=7, help="1 for the loop filter, 2 for CDEF, 4 for restoration")
    parser.add_argument("--random", type=int, default=0, metavar="COUNT")
    parser.add_argument("--filtered", action="store_true", help="allow filters in generated streams")
    parser.add_argument("--seed", type=int, default=1, metavar="N")
    parser.add_argument("--clip", nargs="+", metavar=("FILE", "SEED"))
    options = parser.parse_args()
    if options.clip:
        make_clip(*options.clip, filtered=options.filtered)
        return
    if options.folder is None:
        parser.error("a program and a folder are missing")
    options.folder.mkdir()
    right = refused = compared = 0
    with concurrent.futures.ProcessPoolExecutor() as pool:
        common = options.program.resolve(), options.folder.resolve(), options.filters
        tasks = {path: pool.submit(check, *common, path) for path in options.streams}
        seeds = range(options.seed, options.seed + options.random)
        tasks |= {f"seed {seed}": pool.submit(check_random, *common, seed, options.filtered) for seed in seeds}
        for path, task in tasks.items():
            wrong, count = task.result()
            compared += count
            if wrong:
                print(f"{path}: {wrong}")
            elif count == 0 and path in options.streams:
                print(f"{path}: no pictures")
            elif count == 0:
                refused += 1
            else:
                right += 1
    if options.streams:
        print(checksum([path.read_bytes() for path in options.streams], options.filters))
    print(f"{right} of {len(tasks)} streams are right, with {compared} pictures; dav1d refused {refused} random streams")
    sys.exit(right + refused < len(tasks))


if __name__ == "__main__":
    main()
