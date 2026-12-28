#!/usr/bin/env -S uv run --quiet --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av"]
# ///
"""Check the pictures that media-h264 decodes against those of FFmpeg's decoder.

h264pictures.py <FILE...>              raw H.264 streams, such as the conformance streams of ITU-T H.264.1
h264pictures.py --random <COUNT> [--seed <FIRST>] [--keep <DIR>]
                                       streams that this makes up from all that the standard allows

FFmpeg's decoder comes with PyAV, as that of a distribution can be another one. Pictures are compared sample by sample.
Those that media-h264 says are damaged are counted apart, and so are the units that it refuses.

A stream that is made up has pictures without references: the kinds of macroblock, ways to predict, levels, quantizers,
scaling lists, slices and filter settings are picked at random, but so that no sum is larger than the standard allows.
It is wrong if any of its pictures is not the same, or missing.
"""

from argparse import ArgumentParser
from concurrent.futures import ProcessPoolExecutor
from ctypes import CDLL
from hashlib import md5
from pathlib import Path
import random
import re
import subprocess
import sys
import tempfile

import av
from av.codec.context import Flags

ROOT = Path(__file__).resolve().parents[2]
DECODER = ROOT / "target/release/examples/decode"
CODES = ROOT / "media/codecs/h264/src/decoder/codes.rs"


# --- What both decoders make of a stream ---


def theirs(path):
    """What FFmpeg decodes: the checksums of each picture and of its first plane alone, and the name of the format."""
    pictures, name = [], None
    with av.open(str(path), format="h264") as file:
        # Else it hides fewer columns than the stream says, so that a row starts at an even address.
        file.streams.video[0].codec_context.flags |= Flags.unaligned
        for frame in file.decode(video=0):
            name = frame.format.name
            size = 2 if name.endswith("le") else 1
            whole, first = md5(), None
            for plane in frame.planes:
                rows, width = memoryview(plane), plane.width * size
                for y in range(plane.height):
                    whole.update(rows[y * plane.line_size :][:width])
                first = first or whole.digest()
            pictures.append((whole.digest(), first))
    return pictures, name


def ours(path):
    """What media-h264 decodes: the checksum of each picture, which of them are damaged, and what else it says."""
    with tempfile.TemporaryDirectory() as folder:
        out = Path(folder, "out.yuv")
        made = subprocess.run([DECODER, path, out], capture_output=True, text=True)
        if made.returncode:
            return [], set(), made.stderr.strip()
        count = int(made.stdout.split()[0])
        damaged = {int(number) for number in re.findall(r"^picture (\d+) is damaged$", made.stderr, re.M)}
        said = [line for line in made.stderr.splitlines() if not line.endswith("is damaged")]
        size = out.stat().st_size // max(count, 1)
        with out.open("rb") as file:
            pictures = [md5(file.read(size)).digest() for _ in range(count)]
    return pictures, damaged, "; ".join(said)


def check(path):
    """What is wrong with a file, if anything, and how many pictures are right, damaged and refused."""
    pictures, damaged, said = ours(path)
    if not pictures:
        return None, f"nothing decoded: {said}", 0
    try:
        others, name = theirs(path)
    except av.FFmpegError as error:
        return None, f"FFmpeg can't decode it: {error}", 0
    whole = [index for index in range(len(pictures)) if index not in damaged]
    # FFmpeg adds planes of color to gray pictures, so the first one alone is also right. No other picture is as small.
    known = {checksum for picture in others for checksum in picture}
    wrong = [index for index in whole if pictures[index] not in known]
    note = f"{len(whole) - len(wrong)} of {len(others)} pictures ({name}), {len(damaged)} damaged"
    if said:
        note += f"; {said}"
    if wrong:
        note += f"; wrong: {wrong[:8]}"
    # Whatever was refused may be the reason that one is missing.
    is_short = not said and len(pictures) < len(others)
    if is_short:
        note += "; some are missing"
    return not wrong and not is_short, note, len(whole) - len(wrong)


# --- Streams that are made up ---


def code_table(name):
    """The codes of a table in `codes.rs`, as strings of bits, or a list of such tables."""
    text = CODES.read_text()
    body = re.search(rf"^const {name}: \[(.*?)\] =(.*?)\];$", text, re.M | re.S)[2]
    parts = body.split("&[")[1:] if "&[" in body else [body]
    parts = [[code.replace(" ", "") for code in re.findall(r'"([01 ]*)"', part)] for part in parts]
    return parts if "&[" in body else parts[0]


COUNTS = [code_table(name) for name in ("FEW", "SOME", "MANY")]
DC_COUNTS = {4: code_table("DC_FOUR"), 8: code_table("DC_EIGHT")}
ZEROS = {16: code_table("ZERO_CODES"), 4: code_table("DC_FOUR_ZERO_CODES"), 8: code_table("DC_EIGHT_ZERO_CODES")}
RUNS = code_table("RUN_CODES")

# `coded_block_pattern` for each number that stands for it (table 9-4), in 4:2:0 and 4:2:2, and in the others.
PATTERNS = [47, 31, 15, 0, 23, 27, 29, 30, 7, 11, 13, 14, 39, 43, 45, 46, 16, 3, 5, 10, 12, 19, 21, 26]
PATTERNS += [28, 35, 37, 42, 44, 1, 2, 4, 8, 17, 18, 20, 24, 6, 9, 22, 25, 32, 33, 34, 36, 40, 38, 41]
GRAY_PATTERNS = [15, 0, 7, 11, 13, 14, 3, 5, 10, 12, 1, 2, 4, 8, 6, 9]

PLACES = [(x + 2 * (b % 2), y + 2 * (b // 2)) for b in range(4) for y in (0, 1) for x in (0, 1)]
NORM_FOUR = [16, 18, 20, 23, 25, 29]
NORM_EIGHT = [32, 35, 42, 45, 51, 58]


class Bits:
    """The numbers of a unit, as a string of bits."""

    def __init__(self):
        self.all = []
        self.count = 0

    def put(self, bits):
        self.all.append(bits)
        self.count += len(bits)

    def u(self, count, value):
        if count:
            self.put(f"{value:0{count}b}")

    def flag(self, value):
        self.put("1" if value else "0")

    def ue(self, *values):
        for value in values:
            code = f"{value + 1:b}"
            self.put("0" * (len(code) - 1) + code)

    def se(self, *values):
        self.ue(*(2 * value - 1 if value > 0 else -2 * value for value in values))

    def align(self):
        self.put("0" * (-self.count % 8))

    def unit(self, kind):
        self.put("1")
        self.align()
        payload = int("1" + "".join(self.all), 2).to_bytes(self.count // 8 + 1, "big")[1:]
        payload = re.sub(rb"\0\0(?=[\0-\3])", b"\0\0\3", payload)
        return b"\0\0\1" + bytes([0x60 + kind]) + payload


class Macroblock:
    """What those after it need to know about one."""

    def __init__(self, number):
        self.slice = number
        self.modes = [2] * 16
        self.counts = [[0] * 16 for _ in range(3)]


class Stream:
    """A stream with everything picked by `random`."""

    def __init__(self, seed):
        pick = self.pick = random.Random(seed)
        self.format = pick.choice([0, 1, 1, 2, 3])
        self.bits = pick.choice([8, 8, 9, 10])
        self.below = 6 * (self.bits - 8)
        self.has_lossless = pick.random() < 0.3
        self.width, self.height = pick.randint(1, 6), pick.randint(1, 5)
        self.has_eight = pick.random() < 0.7
        self.quantizer = pick.randint(-self.below, 51)
        # FFmpeg smooths the edges of stored samples with more than 8 bits as if their quantizer was the lowest one. It
        # is 0 (section 8.7.2.1). So there are none, or no edge is smoothed.
        self.has_smoothing = pick.random() < 0.8
        self.has_samples = self.bits == 8 or not self.has_smoothing
        self.has_deblocking = not self.has_smoothing or pick.random() < 0.8
        # How many of the levels of a block are there.
        self.density = pick.choice([0.02, 0.1, 0.4, 1])
        self.units = [self.sequence_set(), self.picture_set()]
        for number in range(pick.randint(1, 3)):
            self.picture(number)

    def lists(self, bits, count):
        """Scaling lists, some of which are the usual ones, or the one before."""
        for index in range(count):
            bits.flag(is_there := self.pick.random() < 0.6)
            if not is_there:
                continue
            size, last = 16 if index < 6 else 64, 8
            stop = self.pick.choice([0, 1, size // 2, size, size, size])
            for place in range(size):
                scale = 0 if place == stop else self.pick.randint(4, 60)
                bits.se((scale - last + 128) % 256 - 128)
                if scale == 0:
                    break
                last = scale

    def sequence_set(self):
        bits = Bits()
        bits.u(8, 244), bits.u(8, 0), bits.u(8, 51)
        bits.ue(0, self.format)
        if self.format == 3:
            bits.flag(False)
        bits.ue(self.bits - 8, self.bits - 8)
        bits.flag(self.has_lossless)
        bits.flag(has_lists := self.pick.random() < 0.4)
        if has_lists:
            self.lists(bits, 12 if self.format == 3 else 8)
        # The number of a frame has 4 bits, pictures are shown in the order of the stream, and none needs others.
        bits.ue(0, 2, 0), bits.flag(False)
        bits.ue(self.width - 1, self.height - 1)
        bits.put("1100")
        return bits.unit(7)

    def picture_set(self):
        bits = Bits()
        bits.ue(0, 0), bits.put("00"), bits.ue(0, 0, 0), bits.put("000")
        bits.se(self.quantizer - 26, 0)
        # FFmpeg takes color for lossless if its own quantizer is the lowest, and not that of luma (section 7.4.5).
        most = 0 if self.has_lossless else 12
        offsets = [self.pick.randint(-most, most), self.pick.randint(-most, most)]
        bits.se(offsets[0])
        bits.flag(self.has_deblocking), bits.put("00")
        bits.flag(self.has_eight)
        bits.flag(has_lists := self.pick.random() < 0.4)
        if has_lists:
            self.lists(bits, 6 + (6 if self.format == 3 else 2) * self.has_eight)
        bits.se(offsets[1])
        return bits.unit(8)

    def picture(self, number):
        size = self.width * self.height
        self.macroblocks = [None] * size
        starts = sorted({0, *(self.pick.randrange(size) for _ in range(self.pick.choice([0, 0, 1, 4])))})
        for index, (start, end) in enumerate(zip(starts, starts[1:] + [size])):
            bits = Bits()
            bits.ue(start, 7, 0), bits.u(4, 0), bits.ue(number % 2), bits.put("00")
            low = self.has_lossless and self.pick.random() < 0.6
            quantizer = -self.below if low else self.pick.randint(-self.below, 51)
            bits.se(quantizer - self.quantizer)
            if self.has_deblocking:
                bits.ue(edges := self.pick.randrange(3) if self.has_smoothing else 1)
                if edges != 1:
                    bits.se(self.pick.randint(-6, 6), self.pick.randint(-6, 6))
            for address in range(start, end):
                quantizer = self.macroblock(bits, address, index, quantizer)
            self.units.append(bits.unit(5))

    def near(self, address, number):
        """The macroblocks of the same slice on the left, above, and above on both sides."""
        x, width = address % self.width, self.width
        offsets = [(x > 0, 1), (True, width), (x > 0, width + 1), (x + 1 < width, width - 1)]
        found = []
        for is_there, offset in offsets:
            other = self.macroblocks[address - offset] if is_there and address >= offset else None
            found.append(other if other and other.slice == number else None)
        return found

    def macroblock(self, bits, address, number, quantizer):
        pick = self.pick
        near = self.near(address, number)
        own = self.macroblocks[address] = Macroblock(number)
        color = {1: 2, 2: 4}.get(self.format, 0)
        alike = 3 if self.format == 3 else 1
        kind = pick.choice([4, 4, 4, 8, 8, 8, 16, 16, 16] + [0] * self.has_samples)
        if kind == 8 and not self.has_eight:
            kind = 4
        if kind == 0:
            bits.ue(25)
            bits.align()
            # See `levels` for the case without loss.
            most = 1 << self.bits
            low, high = (3 * most // 8, 5 * most // 8) if self.has_lossless else (0, most - 1)
            for _ in range(256 * alike + 2 * 32 * color):
                bits.u(self.bits, pick.randint(low, high))
            own.counts = [[16] * 16 for _ in range(3)]
            return quantizer
        left, above, corner, right = near
        # FFmpeg adds differences without loss to the row above after smoothing it. Pictures are predicted from what is not
        # smoothed (section 8.3).
        has_vertical = above and not (self.has_lossless and self.has_smoothing)
        whole = [2] + [0] * bool(has_vertical) + [1] * bool(left) + [3] * bool(left and above and corner)
        luma = pick.choice([0, 0, 15] if kind == 16 else range(16))
        pattern = luma + 16 * (pick.randrange(3) if color else 0)
        if kind == 16:
            bits.ue(1 + pick.choice(whole) + 4 * (pattern // 16) + 12 * (luma > 0))
        else:
            bits.ue(0)
            if self.has_eight:
                bits.flag(kind == 8)
            self.modes(bits, own, near, kind)
        if color:
            # The numbers of the modes are others than for luma.
            bits.ue({2: 0, 1: 1, 0: 2, 3: 3}[pick.choice(whole)])
        if kind != 16:
            bits.ue((PATTERNS if color else GRAY_PATTERNS).index(pattern))
        if pattern or kind == 16:
            step = 0
            if pick.random() < 0.3:
                step = pick.randint(-26 - self.below // 2, 25 + self.below // 2)
            if self.has_lossless and pick.random() < 0.4:
                # Back to where there is no loss.
                step = max(-self.below - quantizer, -26 - self.below // 2)
            bits.se(step)
            quantizer = (quantizer + step + self.below) % (52 + self.below) - self.below
        quantizer_in_full = quantizer + self.below
        is_lossless = self.has_lossless and quantizer_in_full == 0
        for plane in range(alike):
            self.luma(bits, own, near, plane, kind, luma, None if is_lossless else quantizer_in_full)
        if pattern >= 16:
            self.color(bits, own, near, color, pattern // 16, None if is_lossless else quantizer_in_full)
        return quantizer

    def modes(self, bits, own, near, kind):
        left, above, corner, right = near
        for x, y in PLACES if kind == 4 else [(0, 0), (2, 0), (0, 2), (2, 2)]:
            has_left, has_above = x > 0 or left, y > 0 or above
            has_corner = corner if x == y == 0 else has_above if y == 0 else has_left if x == 0 else True
            modes = [2] + [0, 3, 7] * bool(has_above) + [1, 8] * bool(has_left)
            modes += [4, 5, 6] * bool(has_left and has_above and has_corner)
            mode = self.pick.choice(modes)
            expected = 2
            if has_left and has_above:
                before = own.modes[4 * y + x - 1] if x else left.modes[4 * y + 3]
                expected = min(before, own.modes[4 * y + x - 4] if y else above.modes[12 + x])
            bits.flag(mode == expected)
            if mode != expected:
                bits.u(3, mode - (mode > expected))
            for index in range(kind // 4):
                own.modes[4 * (y + index) + x : 4 * (y + index) + x + kind // 4] = [mode] * (kind // 4)

    def expected_count(self, own, near, plane, x, y, columns, rows):
        left = own.counts[plane][columns * y + x - 1] if x else near[0] and near[0].counts[plane][columns * (y + 1) - 1]
        above = own.counts[plane][columns * (y - 1) + x] if y else near[1] and near[1].counts[plane][columns * (rows - 1) + x]
        counts = [count for count in (left, above) if count is not None]
        return (sum(counts) + len(counts) - 1) // max(len(counts), 1)

    def levels(self, size, quantizer, factor):
        """Levels of a block that don't add up to more than a transform may have. `factor` is what one is multiplied with
        at most when `quantizer` is 0."""
        # The largest weight of a list is 60, or 42 in the usual ones.
        if quantizer is None:
            room = 1
        else:
            # Without loss, no sample may be too large (section 8.5.1), so those before it stay away from the ends.
            most = 1 << (self.bits + (2 if self.has_lossless else 5))
            room = most // max((60 * factor << (quantizer // 6)) >> 4, 1)
        levels = [0] * size
        density = min(self.density, 0.1) if quantizer is None else self.density
        for place in range(size):
            if room < 1 or self.pick.random() > density:
                continue
            most = self.pick.choice([1, 1, 1, 2, 8, 100, 1 << (self.bits + 6)])
            level = self.pick.randint(1, max(min(room, most), 1))
            room -= level
            levels[place] = level * self.pick.choice([-1, 1])
        return levels

    def luma(self, bits, own, near, plane, kind, pattern, quantizer):
        # The quantizers of the planes of color can be up to 12 higher.
        full = None if quantizer is None else min(quantizer + 12 * (plane > 0), 51 + self.below)
        norm = NORM_FOUR if kind != 8 else [value / 4 for value in NORM_EIGHT]
        factor = 0 if full is None else int(norm[full % 6]) + 1
        if kind == 16:
            # All levels of the macroblock count together, as the DC levels are for each of the blocks.
            count = self.expected_count(own, near, plane, 0, 0, 4, 4)
            self.block(bits, [level // 2 for level in self.levels(16, full, factor)], count)
        for block, (x, y) in enumerate(PLACES):
            if not pattern >> (block // 4) & 1:
                continue
            if kind == 8:
                if block % 4 == 0:
                    eight = self.levels(64, full, factor)
                levels = eight[block % 4 :: 4]
            else:
                levels = self.levels(16 - (kind == 16), full, factor)
                if kind == 16:
                    levels = [int(level / 2) for level in levels]
            count = self.expected_count(own, near, plane, x, y, 4, 4)
            own.counts[plane][4 * y + x] = self.block(bits, levels, count)

    def color(self, bits, own, near, rows, pattern, quantizer):
        full = None if quantizer is None else min(quantizer + 12 + 3, 51 + self.below + 3)
        factor = 0 if full is None else NORM_FOUR[full % 6] + 1
        for _ in range(2):
            self.block(bits, [int(level / 4) for level in self.levels(2 * rows, full, factor)], None)
        if pattern == 1:
            return
        for plane in (1, 2):
            for block in range(2 * rows):
                x, y = block % 2, block // 2
                levels = [int(level / 2) for level in self.levels(15, full, factor)]
                count = self.expected_count(own, near, plane, x, y, 2, rows)
                own.counts[plane][block] = self.block(bits, levels, count)

    def block(self, bits, levels, near):
        """Puts down the levels of a block (section 9.2) and says how many are not 0. `near` is None for the DC levels
        of color."""
        size = len(levels)
        places = [place for place, level in enumerate(levels) if level]
        count = len(places)
        found = [levels[place] for place in reversed(places)]
        ones = 0
        while ones < min(count, 3) and abs(found[ones]) == 1:
            ones += 1
        if near is None:
            bits.put(DC_COUNTS[size][4 * count + ones])
        elif near < 8:
            bits.put(COUNTS[(near >= 2) + (near >= 4)][4 * count + ones])
        else:
            bits.u(6, 4 * (count - 1) + ones if count else 3)
        if not count:
            return 0
        for level in found[:ones]:
            bits.flag(level < 0)
        length = int(count > 10 and ones < 3)
        for index, level in enumerate(found[ones:]):
            code = 2 * abs(level) - 2 + (level < 0) - (2 if index == 0 and ones < 3 else 0)
            self.level(bits, code, length)
            length = max(length, 1)
            if abs(level) > 3 << (length - 1) and length < 6:
                length += 1
        left = places[-1] + 1 - count
        if count < size:
            bits.put(ZEROS[size if near is None else 16][count - 1][left])
        for index in range(count - 1, 0, -1):
            if left == 0:
                break
            run = places[index] - places[index - 1] - 1
            bits.put(RUNS[min(left, 7) - 1][run])
            left -= run
        return count

    @staticmethod
    def level(bits, code, length):
        if length == 0 and code < 14:
            bits.put("0" * code + "1")
        elif length == 0 and code < 30:
            bits.put("0" * 14 + "1"), bits.u(4, code - 14)
        elif length > 0 and code < 15 << length:
            bits.put("0" * (code >> length) + "1"), bits.u(length, code & (1 << length) - 1)
        else:
            code -= max(15 << length, 30) if length == 0 else 15 << length
            zeros = 15
            while code >= (1 << (zeros - 3)) + ((1 << (zeros - 3)) - 4096 if zeros > 15 else 0):
                zeros += 1
            if zeros > 15:
                code -= (1 << (zeros - 3)) - 4096
            bits.put("0" * zeros + "1"), bits.u(zeros - 3, code)


def use_plain_code():
    """Makes FFmpeg do without the special instructions of the processor. With them, it rounds the DC levels of luma in
    another way where they are multiplied with more than 32767."""
    library = next(Path(av.__file__).parents[1].glob("av.libs/libavutil*"))
    CDLL(str(library)).av_force_cpu_flags(0)


def check_random(seed, keep):
    """What is wrong with a stream that is made up from this number, if anything, and how many pictures it has."""
    stream = Stream(seed)
    with tempfile.TemporaryDirectory() as folder:
        path = Path(keep or folder, f"{seed}.h264")
        path.write_bytes(b"".join(stream.units))
        what = f"seed {seed} (4:{'0:0 2:0 2:2 4:4'.split()[stream.format]}, {stream.bits} bits)"
        pictures, damaged, said = ours(path)
        others, name = theirs(path)
        others = [first if stream.format == 0 else whole for whole, first in others]
        if damaged or said:
            return f"{what}: {len(damaged)} damaged; {said}", 0
        if pictures != others:
            same = sum(our == their for our, their in zip(pictures, others))
            return f"{what}: {same} of {len(others)} pictures are the same, and there are {len(pictures)} ({name})", 0
        if keep:
            path.unlink()
        return None, len(pictures)


def main():
    parser = ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("files", nargs="*", type=Path)
    parser.add_argument("--random", type=int, default=0, metavar="COUNT", help="make up so many streams")
    parser.add_argument("--seed", type=int, default=0, help="the number of the first one")
    parser.add_argument("--keep", type=Path, metavar="DIR", help="where to put those that are wrong")
    given = parser.parse_args()
    command = ["cargo", "build", "--quiet", "--release", "--manifest-path", ROOT / "Cargo.toml"]
    command += ["--target-dir", ROOT / "target", "-p", "media-h264", "--example", "decode"]
    subprocess.run(command, check=True)
    wrong = 0
    if given.files:
        with ProcessPoolExecutor(16) as pool:
            results = list(zip(given.files, pool.map(check, given.files)))
        for file, (is_right, note, _) in results:
            print(f"{file}: {note}")
        wrong += sum(is_right is False for _, (is_right, _, _) in results)
        skipped = sum(is_right is None for _, (is_right, _, _) in results)
        right = sum(count for _, (_, _, count) in results)
        print(f"{len(results) - wrong - skipped} of {len(results)} streams are right, with {right} pictures")
        print(f"{wrong} are wrong, and {skipped} can't be compared")
    if given.random:
        if given.keep:
            given.keep.mkdir(parents=True, exist_ok=True)
        seeds = range(given.seed, given.seed + given.random)
        with ProcessPoolExecutor(16, initializer=use_plain_code) as pool:
            results = list(pool.map(check_random, seeds, [given.keep] * len(seeds), chunksize=8))
        problems = [problem for problem, _ in results if problem]
        print(*problems[:20], sep="\n", end="\n" if problems else "")
        pictures = sum(count for _, count in results)
        print(f"{len(seeds) - len(problems)} of {len(seeds)} made-up streams are right, with {pictures} pictures")
        wrong += len(problems)
    sys.exit(bool(wrong))


if __name__ == "__main__":
    main()
