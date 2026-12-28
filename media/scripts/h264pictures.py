#!/usr/bin/env -S uv run --quiet --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av"]
# ///
"""Check the pictures that media-h264 decodes against those of FFmpeg's decoder.

h264pictures.py <FILE...>              raw H.264 streams, such as the conformance streams of ITU-T H.264.1
h264pictures.py --random <COUNT> [--seed <FIRST>] [--keep <DIR>]
                                       streams that this makes up

FFmpeg's decoder comes with PyAV, as that of a distribution can be another one. Pictures are compared sample by sample.
A stream is right as a whole if none is missing, damaged or another one. It is right in part if media-h264 refused only
what it says it does not support, and all pictures that it gives without damage are the same. All else is wrong.

A stream that is made up has pictures without references: the kinds of macroblock, ways to predict, levels, quantizers,
scaling lists, slices, hidden edges and filter settings are picked at random, but so that no sum is larger than the
standard allows. Half of the streams have codes (CAVLC), and half contexts (CABAC). It has to be right as a whole.
None has 11 or 13 bits, planes that are coded apart from each other, or color of another depth than luma, which FFmpeg
can't decode. Levels go up to about a thousand, and not to the largest that there can be.

The tables come from media-h264, as FFmpeg can't decode the stream if one of them is wrong.
"""

from argparse import ArgumentParser
from collections import Counter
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
SOURCE = ROOT / "media/codecs/h264/src/decoder"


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
    """What media-h264 decodes: the checksum of each picture, which of them are damaged, and what it refuses."""
    with tempfile.TemporaryDirectory() as folder:
        out = Path(folder, "out.yuv")
        made = subprocess.run([DECODER, path, out], capture_output=True, text=True)
        if made.returncode:
            return [], set(), made.stderr.splitlines()
        count = int(made.stdout.split()[0])
        damaged = {int(number) for number in re.findall(r"^picture (\d+) is damaged$", made.stderr, re.M)}
        said = [line for line in made.stderr.splitlines() if not line.endswith("is damaged")]
        size = out.stat().st_size // max(count, 1)
        with out.open("rb") as file:
            pictures = [md5(file.read(size)).digest() for _ in range(count)]
    return pictures, damaged, said


def check(path):
    """How a file compares, what there is to say about it, and how many pictures are the same."""
    pictures, damaged, said = ours(path)
    is_only_unsupported = all(line.endswith("are not supported") for line in said)
    said = "; ".join(said)
    if not pictures:
        return "skipped" if is_only_unsupported else "wrong", f"nothing decoded: {said}", 0
    try:
        others, name = theirs(path)
    except av.FFmpegError as error:
        return "skipped", f"FFmpeg can't decode it: {error}", 0
    whole = [index for index in range(len(pictures)) if index not in damaged]
    # FFmpeg adds planes of color to gray pictures, so the first one alone is also right. No other picture is as small.
    known = {checksum for picture in others for checksum in picture}
    wrong = [index for index in whole if pictures[index] not in known]
    same = len(whole) - len(wrong)
    note = f"{same} of {len(others)} pictures ({name}), {len(damaged)} damaged"
    if said:
        note += f"; {said}"
    if wrong:
        note += f"; wrong: {wrong[:8]}"
    if not said and same == len(pictures) == len(others):
        result = "whole"
    elif said and is_only_unsupported and not wrong:
        result = "part"
    else:
        result = "wrong"
    return result, note, same


# --- Streams that are made up ---


def code_table(name):
    """The codes of a table in `codes.rs`, as strings of bits, or a list of such tables."""
    text = (SOURCE / "codes.rs").read_text()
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


def numbers(file, name):
    """All numbers of a table."""
    body = re.search(rf"\b{name}: [^=]*= &?\[(.*?)\];$", (SOURCE / file).read_text(), re.M | re.S)[1]
    return [int(number) for number in re.findall(r"-?\b\d+\b", body)]


def pairs(name):
    """The numbers of a table of `contexts.rs` that has two in each place."""
    all = numbers("contexts.rs", name)
    return list(zip(all[::2], all[1::2]))


def starts():
    """How the start of each context follows from the quantizer (tables 9-12 to 9-33)."""
    all = pairs("KINDS")
    all += [(0, 0)] * (60 - len(all)) + pairs("OTHERS")
    all += [(0, 0)] * (1024 - len(all))
    copies = numbers("contexts.rs", "copies")
    for to, source, count in zip(copies[::3], copies[1::3], copies[2::3]):
        all[to : to + count] = all[source : source + count]
    all[1012:1024] = pairs("EIGHT_CODED") * 3
    return all


STARTS = starts()
UNLIKELY = numbers("arithmetic.rs", "UNLIKELY")
NEXT = numbers("arithmetic.rs", "NEXT")

# Which contexts belong to each place: those of 4x4, of 8x8 (table 9-43), and of the DC levels of color.
IN_ORDER = [(place, place) for place in range(15)]
STEPS = {64: pairs("EIGHT"), 4: IN_ORDER, 8: [(min(place // 2, 2),) * 2 for place in range(7)]}

# The first contexts of each kind of block for `coded_block_flag`, `significant_coeff_flag`,
# `last_significant_coeff_flag` and `coeff_abs_level_minus1` (tables 9-34 and 9-40).
FIRST = {"color dc": (97, 149, 210, 257), "color ac": (101, 152, 213, 266)}
for plane, (coded, place, last, level) in enumerate([(85, 105, 166, 227), (460, 484, 572, 952), (472, 528, 616, 982)]):
    FIRST["dc", plane] = coded, place, last, level
    FIRST["ac", plane] = coded + 4, place + 15, last + 15, level + 10
    FIRST["four", plane] = coded + 8, place + 29, last + 29, level + 20
FIRST["eight", 0] = 1012, 402, 417, 426
FIRST["eight", 1] = 1016, 660, 690, 708
FIRST["eight", 2] = 1020, 718, 748, 766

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

    def unit(self, kind, is_ended=False):
        if not is_ended:
            self.put("1")
        self.align()
        payload = int("1" + "".join(self.all), 2).to_bytes(self.count // 8 + 1, "big")[1:]
        payload = re.sub(rb"\0\0(?=[\0-\3])", b"\0\0\3", payload)
        return b"\0\0\1" + bytes([0x60 + kind]) + payload


class Codes:
    """Writes the numbers of macroblocks with a code for each (CAVLC)."""

    has_contexts = False

    def __init__(self, bits, quantizer):
        self.bits = bits

    def end(self, is_last):
        pass

    def kind(self, near, kind):
        self.bits.ue(kind)

    def samples(self, bits, samples):
        self.bits.align()
        for sample in samples:
            self.bits.u(bits, sample)

    def has_eight(self, near, has_eight):
        self.bits.flag(has_eight)

    def mode(self, number):
        self.bits.flag(number is None)
        if number is not None:
            self.bits.u(3, number)

    def color_mode(self, near, mode):
        self.bits.ue(mode)

    def pattern(self, near, pattern, has_color):
        self.bits.ue((PATTERNS if has_color else GRAY_PATTERNS).index(pattern))

    def step(self, step):
        self.bits.se(step)

    def block(self, levels, near, kind):
        """The levels of a block (section 9.2). Says how many are not 0. `near` has the counts of the blocks on the left
        and above, or None."""
        bits, size, is_color_dc = self.bits, len(levels), kind == "color dc"
        near = [count for count in near if count is not None]
        near = (sum(near) + len(near) - 1) // max(len(near), 1)
        places = [place for place, level in enumerate(levels) if level]
        count = len(places)
        found = [levels[place] for place in reversed(places)]
        ones = 0
        while ones < min(count, 3) and abs(found[ones]) == 1:
            ones += 1
        if is_color_dc:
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
            self.level(code, length)
            length = max(length, 1)
            if abs(level) > 3 << (length - 1) and length < 6:
                length += 1
        left = places[-1] + 1 - count
        if count < size:
            bits.put(ZEROS[size if is_color_dc else 16][count - 1][left])
        for index in range(count - 1, 0, -1):
            if left == 0:
                break
            run = places[index] - places[index - 1] - 1
            bits.put(RUNS[min(left, 7) - 1][run])
            left -= run
        return count

    def level(self, code, length):
        bits = self.bits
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


class Arithmetic:
    """Writes the numbers of macroblocks with contexts (CABAC, section 9.3.4)."""

    has_contexts = True

    def __init__(self, bits, quantizer):
        self.bits = bits
        self.bits.put("1" * (-bits.count % 8))
        self.contexts = []
        for slope, offset in STARTS:
            state = min(max((slope * min(max(quantizer, 0), 51) >> 4) + offset, 1), 126)
            self.contexts.append([63 - state, 0] if state < 64 else [state - 64, 1])
        self.has_step = False
        self.start()

    def start(self):
        self.low, self.range, self.waiting, self.is_first = 0, 510, 0, True

    def put(self, bit):
        if self.is_first:
            self.is_first = False
        else:
            self.bits.flag(bit)
        self.bits.put(("0" if bit else "1") * self.waiting)
        self.waiting = 0

    def widen(self):
        while self.range < 256:
            if self.low < 256:
                self.put(0)
            elif self.low >= 512:
                self.low -= 512
                self.put(1)
            else:
                self.low -= 256
                self.waiting += 1
            self.range *= 2
            self.low *= 2

    def decide(self, number, decision):
        context = self.contexts[number]
        state, likely = context
        unlikely = UNLIKELY[4 * state + (self.range >> 6 & 3)]
        self.range -= unlikely
        if decision == likely:
            context[0] = min(state + 1, 62)
        else:
            self.low += self.range
            self.range = unlikely
            context[:] = NEXT[state], likely ^ (state == 0)
        self.widen()

    def toss(self, decision):
        self.low = 2 * self.low + self.range * decision
        if self.low >= 1024:
            self.low -= 1024
            self.put(1)
        elif self.low < 512:
            self.put(0)
        else:
            self.low -= 512
            self.waiting += 1

    def end(self, is_last):
        """Whether something ends here, after which the last bit is a 1."""
        self.range -= 2
        if is_last:
            self.low += self.range
            self.range = 2
        self.widen()
        if is_last:
            self.put(self.low >> 9 & 1)
            self.bits.u(2, self.low >> 7 & 3 | 1)

    def kind(self, near, kind):
        # Those that are not predicted block by block.
        self.decide(3 + sum(bool(other) and other.kind not in (4, 8) for other in near[:2]), int(kind > 0))
        if kind == 0:
            return
        self.end(kind == 25)
        if kind == 25:
            return
        color, mode = divmod((kind - 1) % 12, 4)
        self.decide(6, int(kind > 12))
        self.decide(7, int(color > 0))
        if color:
            self.decide(8, color - 1)
        self.decide(9, mode >> 1)
        self.decide(10, mode & 1)

    def samples(self, bits, samples):
        self.bits.align()
        for sample in samples:
            self.bits.u(bits, sample)
        self.has_step = False
        self.start()

    def has_eight(self, near, has_eight):
        self.decide(399 + sum(bool(other) and other.kind == 8 for other in near[:2]), int(has_eight))

    def mode(self, number):
        self.decide(68, int(number is None))
        if number is not None:
            for place in range(3):
                self.decide(69, number >> place & 1)

    def color_mode(self, near, mode):
        self.decide(64 + sum(bool(other) and other.color_mode > 0 for other in near[:2]), int(mode > 0))
        for place in range(1, min(mode + 1, 3)):
            self.decide(67, int(mode > place))

    def pattern(self, near, pattern, has_color):
        left, above = [other.pattern if other else 15 for other in near[:2]]
        # The four blocks of this macroblock between those of the others.
        for block in range(4):
            before = pattern >> block - 1 if block % 2 else left >> block + 1
            over = pattern >> block - 2 if block > 1 else above >> block + 2
            self.decide(73 + (~before & 1) + 2 * (~over & 1), pattern >> block & 1)
        if has_color:
            left, above, color = left >> 4, above >> 4, pattern >> 4
            self.decide(77 + (left > 0) + 2 * (above > 0), int(color > 0))
            if color:
                self.decide(81 + (left == 2) + 2 * (above == 2), color - 1)
        if pattern == 0:
            # Then no change of the quantizer comes.
            self.has_step = False

    def step(self, step):
        number = 2 * abs(step) - (step > 0)
        for place in range(number + 1):
            self.decide([60 + self.has_step, 62][place] if place < 2 else 63, int(place < number))
        self.has_step = step != 0

    def block(self, levels, near, kind):
        """The levels of a block, or None for `near` if there are some for sure. Says how many are not 0."""
        coded, first_place, first_last, first_level = FIRST[kind]
        places = [place for place, level in enumerate(levels) if level]
        if near is not None:
            left, above = [count is None or count > 0 for count in near]
            self.decide(coded + left + 2 * above, int(bool(places)))
        if not places:
            return 0
        steps = STEPS[len(levels)] if len(levels) in STEPS else IN_ORDER
        for place, (step, last) in enumerate(steps[: len(levels) - 1]):
            self.decide(first_place + step, int(levels[place] != 0))
            if levels[place]:
                self.decide(first_last + last, int(place == places[-1]))
                if place == places[-1]:
                    break
        ones = larger = 0
        for place in reversed(places):
            size = abs(levels[place])
            self.decide(first_level + (0 if larger else min(4, 1 + ones)), int(size > 1))
            if size > 1:
                context = first_level + 5 + min(larger, 3 if kind == "color dc" else 4)
                for more in range(2, min(size, 15)):
                    self.decide(context, 1)
                if size < 15:
                    self.decide(context, 0)
                else:
                    self.rest(size - 15)
                larger += 1
            else:
                ones += 1
            self.toss(int(levels[place] < 0))
        return len(places)

    def rest(self, value):
        """What is left of a large level (section 9.3.2.3)."""
        length = (value + 1).bit_length() - 1
        for place in range(length):
            self.toss(1)
        self.toss(0)
        for place in reversed(range(length)):
            self.toss(value + 1 >> place & 1)


def shared(levels, quantizer):
    """Half of each level, so that DC levels and others together don't add up to too much. Without loss, each belongs to
    a sample of its own."""
    return levels if quantizer is None else [int(level / 2) for level in levels]


class Macroblock:
    """What those after it need to know about one."""

    def __init__(self, number):
        self.slice = number
        # 0 if its samples are there as they are, 16 if it is predicted as a whole, or else the size of its blocks.
        self.kind = 4
        self.modes = [2] * 16
        self.color_mode = 0
        self.pattern = 0
        # How many levels each block has, and the DC levels of each plane.
        self.counts = [[0] * 16 for _ in range(3)]
        self.dc = [0] * 3


class Stream:
    """A stream with everything picked by `random`."""

    def __init__(self, seed):
        pick = self.pick = random.Random(seed)
        self.format = pick.choice([0, 1, 1, 2, 3])
        self.bits = pick.choice([8, 8, 9, 10, 12, 14])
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
        self.writer = pick.choice([Codes, Arithmetic])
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
        bits.put("11")
        # How much is hidden on the left, right, top and bottom, in steps that take in whole samples of color.
        bits.flag(is_cut := self.pick.random() < 0.3)
        if is_cut:
            across, down = {1: (8, 8), 2: (8, 16)}.get(self.format, (16, 16))
            for size in (across * self.width, down * self.height):
                before = self.pick.randrange(size) if self.pick.random() < 0.5 else 0
                bits.ue(before, self.pick.randrange(min(size - before, 16)))
        bits.flag(False)
        return bits.unit(7)

    def picture_set(self):
        bits = Bits()
        bits.ue(0, 0), bits.flag(self.writer.has_contexts), bits.put("0"), bits.ue(0, 0, 0), bits.put("000")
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
            # Prediction from a plane can go up to the ends of the range, where blocks without loss may add nothing (see
            # `levels`). So no slice has both.
            self.has_plane = not self.has_lossless or self.pick.random() < 0.4
            low = not self.has_plane and self.pick.random() < 0.6
            lowest = -self.below + (self.has_lossless and self.has_plane)
            quantizer = lowest if low else self.pick.randint(lowest, 51)
            bits.se(quantizer - self.quantizer)
            if self.has_deblocking:
                bits.ue(edges := self.pick.randrange(3) if self.has_smoothing else 1)
                if edges != 1:
                    bits.se(self.pick.randint(-6, 6), self.pick.randint(-6, 6))
            writer = self.writer(bits, quantizer)
            for address in range(start, end):
                quantizer = self.macroblock(writer, address, index, quantizer)
                writer.end(address + 1 == end)
            unit = bits.unit(5, is_ended=writer.has_contexts)
            if writer.has_contexts and self.pick.random() < 0.1:
                # An encoder may have to make a slice longer (`cabac_zero_words`).
                unit += b"\0\0\3" * self.pick.randint(1, 3)
            self.units.append(unit)

    def near(self, address, number):
        """The macroblocks of the same slice on the left, above, and above on both sides."""
        x, width = address % self.width, self.width
        offsets = [(x > 0, 1), (True, width), (x > 0, width + 1), (x + 1 < width, width - 1)]
        found = []
        for is_there, offset in offsets:
            other = self.macroblocks[address - offset] if is_there and address >= offset else None
            found.append(other if other and other.slice == number else None)
        return found

    def macroblock(self, writer, address, number, quantizer):
        pick = self.pick
        near = self.near(address, number)
        own = self.macroblocks[address] = Macroblock(number)
        color = {1: 2, 2: 4}.get(self.format, 0)
        alike = 3 if self.format == 3 else 1
        kind = pick.choice([4, 4, 4, 8, 8, 8, 16, 16, 16] + [0] * self.has_samples)
        if kind == 8 and not self.has_eight:
            kind = 4
        own.kind = kind
        if kind == 0:
            writer.kind(near, 25)
            # See `levels` for the case without loss.
            most = 1 << self.bits
            low, high = (3 * most // 8, 5 * most // 8) if self.has_lossless else (0, most - 1)
            writer.samples(self.bits, [pick.randint(low, high) for _ in range(256 * alike + 2 * 32 * color)])
            own.counts = [[16] * 16 for _ in range(3)]
            own.dc = [1] * 3
            own.pattern = 47
            return quantizer
        left, above, corner, right = near
        # FFmpeg adds differences without loss to the row above after smoothing it. Pictures are predicted from what is
        # not smoothed (section 8.3).
        has_vertical = above and not (self.has_lossless and self.has_smoothing)
        has_plane = self.has_plane and left and above and corner
        whole = [2] + [0] * bool(has_vertical) + [1] * bool(left) + [3] * bool(has_plane)
        luma = pick.choice([0, 0, 15] if kind == 16 else range(16))
        pattern = luma + 16 * (pick.randrange(3) if color else 0)
        own.pattern = pattern
        if kind == 16:
            writer.kind(near, 1 + pick.choice(whole) + 4 * (pattern // 16) + 12 * (luma > 0))
        else:
            writer.kind(near, 0)
            if self.has_eight:
                writer.has_eight(near, kind == 8)
            self.modes(writer, own, near, kind)
        if color:
            # The numbers of the modes are others than for luma.
            own.color_mode = {2: 0, 1: 1, 0: 2, 3: 3}[pick.choice(whole)]
            writer.color_mode(near, own.color_mode)
        if kind != 16:
            writer.pattern(near, pattern, color > 0)
        if pattern or kind == 16:
            step = 0
            if pick.random() < 0.3:
                step = pick.randint(-26 - self.below // 2, 25 + self.below // 2)
            if not self.has_plane and pick.random() < 0.4:
                # Back to where there is no loss.
                step = max(-self.below - quantizer, -26 - self.below // 2)
            if self.has_lossless and self.has_plane and (quantizer + step + self.below) % (52 + self.below) == 0:
                step = 0
            writer.step(step)
            quantizer = (quantizer + step + self.below) % (52 + self.below) - self.below
        quantizer_in_full = quantizer + self.below
        is_lossless = self.has_lossless and quantizer_in_full == 0
        for plane in range(alike):
            self.luma(writer, own, near, plane, kind, luma, None if is_lossless else quantizer_in_full)
        if pattern >= 16:
            self.color(writer, own, near, color, pattern // 16, None if is_lossless else quantizer_in_full)
        return quantizer

    def modes(self, writer, own, near, kind):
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
            writer.mode(None if mode == expected else mode - (mode > expected))
            for index in range(kind // 4):
                own.modes[4 * (y + index) + x : 4 * (y + index) + x + kind // 4] = [mode] * (kind // 4)

    def counts(self, own, near, plane, x, y, columns, rows):
        """How many levels the blocks on the left and above have, or None if they are not in this slice."""
        left, above, counts = near[0], near[1], own.counts[plane]
        left = counts[columns * y + x - 1] if x else left and left.counts[plane][columns * (y + 1) - 1]
        above = counts[columns * (y - 1) + x] if y else above and above.counts[plane][columns * (rows - 1) + x]
        return left, above

    def dc(self, writer, own, near, plane, levels, kind):
        """The DC levels of a macroblock."""
        if writer.has_contexts:
            counts = [other and other.dc[plane] for other in near[:2]]
        else:
            # Those of color have codes that don't depend on others.
            counts = [] if kind == "color dc" else self.counts(own, near, plane, 0, 0, 4, 4)
        own.dc[plane] = writer.block(levels, counts, kind)

    def levels(self, size, quantizer, factor):
        """Levels of a block that don't add up to more than a transform may have. `factor` is what one is multiplied
        with at most when `quantizer` is 0."""
        # The largest weight of a list is 60, or 42 in the usual ones.
        if quantizer is None:
            room = 1
        else:
            # Without loss, no sample may be out of range (section 8.5.1), so those before it stay away from the ends.
            # About one stream in 200,000 gets there all the same. We clip then, and FFmpeg wraps around.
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

    def luma(self, writer, own, near, plane, kind, pattern, quantizer):
        # The quantizers of the planes of color can be up to 12 higher.
        full = None if quantizer is None else min(quantizer + 12 * (plane > 0), 51 + self.below)
        norm = NORM_FOUR if kind != 8 else [value / 4 for value in NORM_EIGHT]
        factor = 0 if full is None else int(norm[full % 6]) + 1
        if kind == 16:
            # All levels of the macroblock count together, as the DC levels are for each of the blocks.
            levels = shared(self.levels(16, full, factor), full)
            self.dc(writer, own, near, plane, levels, ("dc", plane))
        for block, (x, y) in enumerate(PLACES):
            if not pattern >> (block // 4) & 1:
                continue
            if kind == 8:
                if block % 4 == 0:
                    eight = self.levels(64, full, factor)
                    if writer.has_contexts:
                        self.eight(writer, own, near, plane, x, y, eight)
                if writer.has_contexts:
                    continue
                levels = eight[block % 4 :: 4]
            else:
                levels = self.levels(16 - (kind == 16), full, factor)
                if kind == 16:
                    levels = shared(levels, full)
            counts = self.counts(own, near, plane, x, y, 4, 4)
            own.counts[plane][4 * y + x] = writer.block(levels, counts, ("ac" if kind == 16 else "four", plane))

    def eight(self, writer, own, near, plane, x, y, levels):
        """A block of 8x8 whose levels come at once."""
        counts = None
        if self.format == 3:
            # Blocks of 4x4 in other macroblocks count as if they had no levels.
            counts = list(self.counts(own, near, plane, x, y, 4, 4))
            for index, (is_outside, other) in enumerate(zip((x == 0, y == 0), near)):
                if is_outside and other and other.kind in (4, 16):
                    counts[index] = 0
        elif not any(levels):
            # Else the pattern would say so.
            levels[self.pick.randrange(64)] = 1
        count = writer.block(levels, counts, ("eight", plane))
        for place in (0, 1, 4, 5):
            own.counts[plane][4 * y + x + place] = count

    def color(self, writer, own, near, rows, pattern, quantizer):
        full = None if quantizer is None else min(quantizer + 12 + 3, 51 + self.below + 3)
        factor = 0 if full is None else NORM_FOUR[full % 6] + 1
        for plane in (1, 2):
            levels = self.levels(2 * rows, full, factor)
            # They are multiplied with half as much as the others, or a quarter if there are 8.
            levels = levels if rows == 4 else shared(levels, full)
            self.dc(writer, own, near, plane, levels, "color dc")
        if pattern == 1:
            return
        for plane in (1, 2):
            for block in range(2 * rows):
                x, y = block % 2, block // 2
                levels = shared(self.levels(15, full, factor), full)
                counts = self.counts(own, near, plane, x, y, 2, rows)
                own.counts[plane][block] = writer.block(levels, counts, "color ac")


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
            return f"{what}: {len(damaged)} damaged; {'; '.join(said)}", 0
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
        for file, (result, note, _) in results:
            print(f"{file}: {result}: {note}")
        counts = Counter(result for _, (result, _, _) in results)
        same = sum(count for _, (_, _, count) in results)
        print(f"{len(results)} streams: {counts['whole']} are right as a whole, and {counts['part']} in part")
        print(f"{counts['wrong']} are wrong, {counts['skipped']} can't be compared, and {same} pictures are the same")
        wrong += counts["wrong"]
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
