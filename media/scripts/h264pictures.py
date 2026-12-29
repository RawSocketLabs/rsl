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

A stream that is made up has I, P and B slices: the kinds of macroblock, ways to predict, vectors, levels, quantizers,
scaling lists, weights, slices, hidden edges and filter settings are picked at random, but so that no sum is larger than
the standard allows. So is which pictures are kept, in which order a slice counts them, which numbers of frames are left
out, and in which order pictures are shown. Half of the streams have codes (CAVLC), and half contexts (CABAC). Each has
to be right as a whole. Some have fields next to frames: a pair of fields is a picture, and if one is missing FFmpeg
doesn't show the other one, so that one is only checked where others depend on it. In others of these streams each pair
of macroblocks of a frame can be two fields (MBAFF). There, FFmpeg goes against the standard where intra prediction can
use only one of the two macroblocks on the left, so that such streams have none of what it does in another way (see
`Stream.macroblock`; media-h264 has tests of its own for it). None has 11 or 13 bits, planes that are coded apart from
each other, or color of another depth than luma, which FFmpeg can't decode. None has B slices while a frame counts as
kept whose number was left out, as FFmpeg doesn't know when that would be shown. Levels go up to about a thousand, and
not to the largest that there can be. A few in 100,000 streams without loss differ where a sample is out of range, which
the standard rules out (see `levels`).

The tables come from media-h264, as FFmpeg can't decode the stream if one of them is wrong.
"""

from argparse import ArgumentParser
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
from copy import copy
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
    # What depends on a picture that is not supported is refused if there is nothing else that it could depend on.
    known = [line for line in said if line.endswith("are not supported")]
    is_only_unsupported = bool(known) and all(line in known or line.endswith("depends on are missing") for line in said)
    said = "; ".join(said)
    if not pictures:
        return "skipped" if is_only_unsupported else "wrong", f"nothing decoded: {said}", 0
    try:
        others, name = theirs(path)
    except av.FFmpegError as error:
        return "skipped", f"FFmpeg can't decode it: {error}", 0
    whole = [index for index in range(len(pictures)) if index not in damaged]
    # FFmpeg adds planes of color to gray pictures, so the first one alone is also right. No other picture is as small.
    theirs_too = {checksum for picture in others for checksum in picture}
    wrong = [index for index in whole if pictures[index] not in theirs_too]
    same = len(whole) - len(wrong)
    note = f"{same} of {len(others)} pictures ({name}), {len(damaged)} damaged"
    if said:
        note += f"; {said}"
    if wrong:
        note += f"; wrong: {wrong[:8]}"
    in_order = all(ours in theirs for ours, theirs in zip(pictures, others))
    if not said and in_order and same == len(pictures) == len(others):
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

# The same for macroblocks that depend on other pictures.
INTER_PATTERNS = [0, 16, 1, 2, 4, 8, 32, 3, 5, 10, 12, 15, 47, 7, 11, 13, 14, 6, 9, 31, 35, 37, 42, 44]
INTER_PATTERNS += [33, 34, 36, 40, 39, 43, 45, 46, 17, 18, 20, 24, 19, 21, 26, 28, 23, 27, 29, 30, 22, 25, 38, 41]
GRAY_INTER_PATTERNS = [0, 1, 2, 4, 8, 3, 5, 10, 12, 15, 7, 11, 13, 14, 6, 9]


def numbers(file, name):
    """All numbers of a table."""
    body = re.search(rf"\b{name}: [^=]*= &?\[(.*?)\];$", (SOURCE / file).read_text(), re.M | re.S)[1]
    return [int(number) for number in re.findall(r"-?\b\d+\b", body)]


def pairs(name):
    """The numbers of a table of `contexts.rs` that has two in each place."""
    all = numbers("contexts.rs", name)
    return list(zip(all[::2], all[1::2]))


def starts(name):
    """How the start of each context follows from the quantizer (tables 9-12 to 9-33)."""
    table = numbers("starts.rs", name)
    table = list(zip(table[::2], table[1::2]))
    all = table[:460] + [(0, 0)] * (1024 - 460)
    copies = numbers("starts.rs", "COPIES")
    for to, source, count in zip(copies[::3], copies[1::3], copies[2::3]):
        all[to : to + count] = all[source : source + count]
    all[1012:1024] = table[460:] * 3
    return all


# How a macroblock is divided: as a whole, into halves above each other or next to each other, or into quarters. The
# numbers are the column, row, width and height of each part in blocks of 4x4.
PARTS = [
    [(0, 0, 4, 4)],
    [(0, 0, 4, 2), (0, 2, 4, 2)],
    [(0, 0, 2, 4), (2, 0, 2, 4)],
    [(0, 0, 2, 2), (2, 0, 2, 2), (0, 2, 2, 2), (2, 2, 2, 2)],
]

# The same for the kinds of macroblocks in B slices from 1 on, and which lists each of their halves uses (table 7-14).
USES = {"0": (0,), "1": (1,), "b": (0, 1)}
KINDS = [(0, "0"), (0, "1"), (0, "b")]
KINDS += [(parts, uses) for uses in ("00", "11", "01", "10", "0b", "1b", "b0", "b1", "bb") for parts in (1, 2)]

# How a quarter is divided, and which lists it uses, for the kinds from 1 on (table 7-18).
QUARTERS = [(0, "0"), (0, "1"), (0, "b"), (1, "0"), (2, "0"), (1, "1"), (2, "1"), (1, "b"), (2, "b")]
QUARTERS += [(3, "0"), (3, "1"), (3, "b")]

# Those of I slices, and then those that the others can choose from.
STARTS = [starts(name) for name in ("SLICE_I", "TABLE_0", "TABLE_1", "TABLE_2")]
UNLIKELY = numbers("arithmetic.rs", "UNLIKELY")
NEXT = numbers("arithmetic.rs", "NEXT")

# Which contexts belong to each place: those of 4x4, of 8x8 (table 9-43), and of the DC levels of color.
IN_ORDER = [(place, place) for place in range(15)]
STEPS = {64: pairs("EIGHT"), 4: IN_ORDER, 8: [(min(place // 2, 2),) * 2 for place in range(7)]}
FIELD_STEPS = STEPS | {64: [(step, last) for step, (_, last) in zip(numbers("contexts.rs", "PLACES"), STEPS[64])]}

# The first contexts of each kind of block for `coded_block_flag`, `significant_coeff_flag`,
# `last_significant_coeff_flag` and `coeff_abs_level_minus1` (tables 9-34 and 9-40).
def firsts(color_dc, color_ac, planes, eights):
    first = {"color dc": color_dc, "color ac": color_ac}
    for plane, (coded, place, last, level) in enumerate(planes):
        first["dc", plane] = coded, place, last, level
        first["ac", plane] = coded + 4, place + 15, last + 15, level + 10
        first["four", plane] = coded + 8, place + 29, last + 29, level + 20
        first["eight", plane] = eights[plane]
    return first


FIRST = firsts(
    (97, 149, 210, 257),
    (101, 152, 213, 266),
    [(85, 105, 166, 227), (460, 484, 572, 952), (472, 528, 616, 982)],
    [(1012, 402, 417, 426), (1016, 660, 690, 708), (1020, 718, 748, 766)],
)
FIELD_FIRST = firsts(
    (97, 321, 382, 257),
    (101, 324, 385, 266),
    [(85, 277, 338, 227), (460, 776, 864, 952), (472, 820, 908, 982)],
    [(1012, 436, 451, 426), (1016, 675, 699, 708), (1020, 733, 757, 766)],
)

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

    def unit(self, kind, is_ended=False, importance=3):
        if not is_ended:
            self.put("1")
        self.align()
        payload = int("1" + "".join(self.all), 2).to_bytes(self.count // 8 + 1, "big")[1:]
        payload = re.sub(rb"\0\0(?=[\0-\3])", b"\0\0\3", payload)
        return b"\0\0\1" + bytes([32 * importance + kind]) + payload


class Codes:
    """Writes the numbers of macroblocks with a code for each (CAVLC)."""

    has_contexts = False

    def __init__(self, bits, quantizer, table, slice, is_field):
        self.bits = bits
        self.slice = slice
        self.skipped = 0

    def turn(self, is_field):
        """Whether the next macroblocks are those of fields. Codes don't depend on it."""

    def field(self, near, is_field):
        self.bits.flag(is_field)

    def end(self, is_last):
        if is_last and self.skipped:
            self.bits.ue(self.skipped)

    def skip(self, near, is_skipped):
        if is_skipped:
            self.skipped += 1
        else:
            self.bits.ue(self.skipped)
            self.skipped = 0

    def kind(self, near, kind):
        self.bits.ue(kind + {"I": 0, "P": 5, "B": 23}[self.slice])

    def inter(self, near, kind, divisions):
        self.bits.ue(kind, *divisions)

    def index(self, near, index, most):
        if most == 1:
            self.bits.flag(index == 0)
        else:
            self.bits.ue(index)

    def change(self, near, change):
        self.bits.se(*change)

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

    def pattern(self, near, pattern, has_color, is_inter):
        tables = (GRAY_INTER_PATTERNS, INTER_PATTERNS) if is_inter else (GRAY_PATTERNS, PATTERNS)
        self.bits.ue(tables[has_color].index(pattern))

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

    def __init__(self, bits, quantizer, table, slice, is_field):
        self.turn(is_field)
        self.bits = bits
        self.slice = slice
        self.bits.put("1" * (-bits.count % 8))
        self.contexts = []
        for slope, offset in STARTS[table]:
            state = min(max((slope * min(max(quantizer, 0), 51) >> 4) + offset, 1), 126)
            self.contexts.append([63 - state, 0] if state < 64 else [state - 64, 1])
        self.has_step = False
        self.start()

    def turn(self, is_field):
        """Whether the next macroblocks are those of fields."""
        self.first, self.steps = (FIELD_FIRST, FIELD_STEPS) if is_field else (FIRST, STEPS)

    def field(self, near, is_field):
        """`near` is how many of the pairs on the left and above are fields."""
        self.decide(70 + near, int(is_field))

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

    def skip(self, near, is_skipped):
        first = 24 if self.slice == "B" else 11
        self.decide(first + sum(bool(other) and not other.is_skipped for other in near[:2]), int(is_skipped))
        if is_skipped:
            self.has_step = False

    def kind(self, near, kind):
        if self.slice == "P":
            self.decide(14, 1)
            first, contexts = 17, (18, 19, 19, 20, 20)
        elif self.slice == "B":
            self.kind_in_b(near, "111101")
            first, contexts = 32, (33, 34, 34, 35, 35)
        else:
            # Those that are not predicted block by block.
            first = 3 + sum(bool(other) and other.kind not in (4, 8) for other in near[:2])
            contexts = 6, 7, 8, 9, 10
        self.decide(first, int(kind > 0))
        if kind == 0:
            return
        self.end(kind == 25)
        if kind == 25:
            return
        color, mode = divmod((kind - 1) % 12, 4)
        self.decide(contexts[0], int(kind > 12))
        self.decide(contexts[1], int(color > 0))
        if color:
            self.decide(contexts[2], color - 1)
        self.decide(contexts[3], mode >> 1)
        self.decide(contexts[4], mode & 1)

    def kind_in_b(self, near, decisions):
        """The kind of a macroblock in a B slice (table 9-37)."""
        first = 27 + sum(bool(other) and not other.is_skipped and not other.is_direct for other in near[:2])
        for place, decision in enumerate(decisions):
            context = [first, 30, 32 - (decisions[1:2] == "1")][place] if place < 3 else 32
            self.decide(context, int(decision))

    def inter(self, near, kind, divisions):
        if self.slice == "B":
            decisions = {0: "0", 1: "100", 2: "101", 11: "111110", 22: "111111"}.get(kind)
            if 3 <= kind < 11:
                decisions = f"11{kind - 3:04b}"
            elif 12 <= kind < 22:
                decisions = f"11{kind + 4:05b}"
            self.kind_in_b(near, decisions)
            for division in divisions:
                self.quarter(division)
            return
        self.decide(14, 0)
        first, second = [(0, 0), (1, 1), (1, 0), (0, 1)][kind]
        self.decide(15, first)
        self.decide(16 + first, second)
        for division in divisions:
            for place, decision in enumerate([(1,), (0, 0), (0, 1, 1), (0, 1, 0)][division]):
                self.decide(21 + place, decision)

    def quarter(self, kind):
        """The kind of a quarter in a B slice (table 9-38)."""
        if kind < 3:
            decisions = ["0", "100", "101"][kind]
        elif kind < 7:
            decisions = f"110{kind - 3:02b}"
        else:
            decisions = f"1110{kind - 7:02b}" if kind < 11 else f"1111{kind - 11}"
        for place, decision in enumerate(decisions):
            context = 39
            if place < 2:
                context = 36 + place
            elif place == 2 and decisions[1] == "1":
                context = 38
            self.decide(context, int(decision))

    def index(self, near, index, most):
        for place in range(index + 1):
            context = (near[0] > 0) + 2 * (near[1] > 0) if place == 0 else min(3 + place, 5)
            self.decide(54 + context, int(place < index))

    def change(self, near, change):
        for first, sum, step in zip((40, 47), near, change):
            size = abs(step)
            for place in range(min(size + 1, 9)):
                context = (sum > 2) + (sum > 32) if place == 0 else min(2 + place, 6)
                self.decide(first + context, int(place < size))
            if size >= 9:
                self.rest(size - 9, 3)
            if size:
                self.toss(int(step < 0))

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

    def pattern(self, near, pattern, has_color, is_inter):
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
        coded, first_place, first_last, first_level = self.first[kind]
        places = [place for place, level in enumerate(levels) if level]
        if near is not None:
            left, above = [count is None or count > 0 for count in near]
            self.decide(coded + left + 2 * above, int(bool(places)))
        if not places:
            return 0
        steps = self.steps.get(len(levels), IN_ORDER)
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

    def rest(self, value, least=0):
        """What is left of a large number, with `least` bits at least (section 9.3.2.3)."""
        value += 1 << least
        length = value.bit_length() - 1
        for place in range(length - least):
            self.toss(1)
        self.toss(0)
        for place in reversed(range(length)):
            self.toss(value >> place & 1)


def shared(levels, quantizer):
    """Half of each level, so that DC levels and others together don't add up to too much. Without loss, each belongs to
    a sample of its own."""
    return levels if quantizer is None else [int(level / 2) for level in levels]


class Macroblock:
    """What those after it need to know about one."""

    def __init__(self, number, is_field=False):
        self.slice = number
        # Whether it is one of a pair that is coded as two fields, in a frame.
        self.is_field = is_field
        # 0 if its samples are there as they are, 16 if it is predicted as a whole, or else the size of its blocks.
        self.kind = 4
        # Whether it depends on other pictures, and then the size of the blocks of its transform is `kind`.
        self.is_inter = self.is_skipped = False
        # Whether nothing says where it comes from.
        self.is_direct = False
        # For each list and block of 4x4, which picture it comes from, and how much its vector differs from what is
        # expected. Both are 0 if nothing is said about it.
        self.indices = [[0] * 16, [0] * 16]
        self.changes = [[(0, 0)] * 16, [(0, 0)] * 16]
        self.modes = [2] * 16
        self.color_mode = 0
        self.pattern = 0
        # How many levels each block has, and the DC levels of each plane.
        self.counts = [[0] * 16 for _ in range(3)]
        self.dc = [0] * 3
        # The macroblocks in which the first samples of its rows of blocks are, and all in which some are. These are others
        # only in what a macroblock sees on its left (see `Left`).
        self.firsts, self.all = [self] * 4, [{self}] * 4

    def seen(self, is_field):
        """What one below it knows about it, which may be one of a frame next to one of a field."""
        if self.is_field == is_field:
            return self
        other = copy(self)
        other.indices = [[index if is_field else index >> 1 for index in all] for all in self.indices]
        other.changes = [[(x, y // 2 if is_field else 2 * y) for x, y in all] for all in self.changes]
        return other


class Left(Macroblock):
    """What a macroblock in a frame of pairs sees on its left: rows of the two of a pair (table 6-4)."""

    def __init__(self, pair, is_field, is_bottom, format):
        self.pair, self.is_field, self.is_bottom = pair, is_field, is_bottom
        first = self.place(0, 16)[0]
        super().__init__(first.slice, is_field)
        for name in ("kind", "is_inter", "is_skipped", "is_direct", "color_mode", "dc"):
            setattr(self, name, getattr(first, name))
        self.pattern = first.pattern & 48
        self.firsts = [self.place(4 * row, 16)[0] for row in range(4)]
        self.all = [{self.place(4 * row + line, 16)[0] for line in range(4)} for row in range(4)]
        for row in range(4):
            other, line = self.place(4 * row, 16)
            from_ = 4 * (line // 4) + 3
            self.modes[4 * row + 3] = other.modes[from_]
            other_seen = other.seen(is_field)
            for number in (0, 1):
                self.indices[number][4 * row + 3] = other_seen.indices[number][from_]
                self.changes[number][4 * row + 3] = other_seen.changes[number][from_]
            if row % 2 == 0:
                self.pattern |= (other.pattern >> 2 * (line // 8) + 1 & 1) << row + 1
        for plane in range(3):
            columns, rows = (2, {1: 2, 2: 4}[format]) if plane and format in (1, 2) else (4, 4)
            for row in range(rows):
                other, line = self.place(4 * row, 4 * rows)
                self.counts[plane][columns * (row + 1) - 1] = other.counts[plane][columns * (line // 4 + 1) - 1]

    def place(self, line, height):
        """Which macroblock has the sample next to a line of the current one, and in which of its own lines."""
        if self.is_field == self.pair[0].is_field:
            return self.pair[self.is_bottom], line
        if self.is_field:
            line = 2 * line + self.is_bottom
            return self.pair[line // height], line % height
        line += height * self.is_bottom
        return self.pair[line % 2], line // 2


class Entry:
    """A frame that others can depend on. What there is twice is for its top field and its bottom field."""

    def __init__(self, number, is_there=True):
        self.number = number
        # What each field is kept for: "short" or the index under which it is kept for a long time, or None if it isn't.
        self.roles = [None, None] if is_there else ["short", "short"]
        # Whether it is in the stream. Else its number was left out.
        self.is_there = is_there
        # Whether it is coded as fields, and whether as only one.
        self.has_fields = self.is_alone = False
        # Whether each pair of its macroblocks can be fields.
        self.has_pairs = False
        # When it is shown, next to the others, and the different lists that its slices have.
        self.orders = [None, None]
        self.lists = [set(), set()]
        self.is_restart = False

    @property
    def order(self):
        return min(order for order in self.orders if order is not None)

    def has_short(self):
        return "short" in self.roles


class Stream:
    """A stream with everything picked by `random`."""

    def __init__(self, seed):
        pick = self.pick = random.Random(seed)
        self.format = pick.choice([0, 1, 1, 2, 3])
        self.bits = pick.choice([8, 8, 9, 10, 12, 14])
        self.below = 6 * (self.bits - 8)
        self.has_lossless = pick.random() < 0.3
        self.width, self.height = pick.randint(1, 6), pick.randint(1, 5)
        self.has_inter = pick.random() < 0.8
        # How many pictures are kept, how many can wait to be shown, and how their order follows from the stream.
        self.references = pick.randint(1, 5) if self.has_inter else pick.randint(0, 1)
        self.order = pick.choice([0, 0, 1, 2])
        self.reordered = pick.choice([0, 1, 2, 3]) if self.order == 0 else 0
        self.has_gaps = pick.random() < 0.5
        self.is_apart = pick.random() < 0.3
        self.has_two = self.has_inter and pick.random() < 0.7
        self.has_coarse = pick.random() < 0.5
        self.usual = pick.randint(1, 3), pick.randint(1, 3)
        # Without loss, no sample may be out of range (see `levels`), where a weight can bring many.
        self.is_weighted = not self.has_lossless and pick.random() < 0.5
        # Whether two samples count the same (0), as much as the stream says (1), or by the time between them (2).
        self.mix = 0 if self.has_lossless else pick.randrange(3)
        # Prediction from a plane can go up to the ends of the range too, so no stream has both.
        self.has_plane = not self.has_lossless or pick.random() < 0.3
        self.has_eight = pick.random() < 0.7
        self.quantizer = pick.randint(-self.below, 51)
        # FFmpeg smooths the edges of stored samples with more than 8 bits as if their quantizer was the lowest one. It
        # is 0 (section 8.7.2.1). So there are none, or no edge is smoothed.
        self.has_smoothing = pick.random() < 0.8
        self.has_samples = self.bits == 8 or not self.has_smoothing
        self.has_deblocking = not self.has_smoothing or pick.random() < 0.8
        self.writer = pick.choice([Codes, Arithmetic])
        # Whether pictures can be fields. Then `height` is that of one of them, and all blocks move like the one in the
        # corner of their quarter if nothing is said about them (section 7.4.2.1.1).
        self.has_fields = pick.random() < 0.4
        self.has_coarse = self.has_coarse or self.has_fields
        # Whether each pair of macroblocks of a frame can be two fields.
        self.has_pairs = self.has_fields and pick.random() < 0.6
        # How much later the bottom field is shown, where the order follows from the numbers.
        self.later = pick.randint(0, 1) if self.has_fields and self.order == 1 else 0
        self.parity = None
        # How many of the levels of a block are there.
        self.density = pick.choice([0.02, 0.1, 0.4, 1])
        # When each frame is shown: after which start of the order, and where in it. Last is whether only one field is there.
        self.shown, self.starts, self.can_be_alone = [], 0, True
        self.units = [self.sequence_set(), self.picture_set()]
        self.kept, self.number, self.was_needed, self.idrs, self.before_restart = [], 0, True, 0, None
        for number in range(pick.randint(1, 8 if self.has_inter else 3)):
            self.picture(number == 0 or pick.random() < (0.1 if self.has_inter else 0.6))

    def scales(self, bits, count):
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
            self.scales(bits, 12 if self.format == 3 else 8)
        # The number of a frame has 4 bits.
        bits.ue(0, self.order)
        if self.order == 0:
            bits.ue(2)
        elif self.order == 1:
            # The pictures of a cycle follow each other in these steps. Those that no other needs come a bit after that.
            bits.flag(True), bits.se(1, self.later), bits.ue(3), bits.se(2, 4, 3)
        bits.ue(self.references), bits.flag(self.has_gaps)
        bits.ue(self.width - 1, self.height - 1)
        bits.put(f"0{self.has_pairs:d}" if self.has_fields else "1"), bits.flag(self.has_coarse)
        # How much is hidden on the left, right, top and bottom, in steps that take in whole samples of color.
        bits.flag(is_cut := self.pick.random() < 0.3)
        if is_cut:
            across, down = {1: (8, 8), 2: (8, 16)}.get(self.format, (16, 16))
            for size in (across * self.width, down * self.height):
                before = self.pick.randrange(size) if self.pick.random() < 0.5 else 0
                bits.ue(before, self.pick.randrange(min(size - before, 16)))
        bits.flag(is_told := self.reordered > 0 or self.pick.random() < 0.5)
        if is_told:
            # How many pictures wait, and how many there are at once. FFmpeg would have to guess it.
            bits.put("00000000" "1" "1"), bits.ue(0, 0, 16, 16)
            bits.ue(self.reordered, min(self.references + self.reordered + 1, 16))
        return bits.unit(7)

    def picture_set(self):
        bits = Bits()
        bits.ue(0, 0), bits.flag(self.writer.has_contexts), bits.put("0")
        bits.ue(0, self.usual[0] - 1, self.usual[1] - 1), bits.flag(self.is_weighted), bits.u(2, self.mix)
        bits.se(self.quantizer - 26, 0)
        # FFmpeg takes color for lossless if its own quantizer is the lowest, and not that of luma (section 7.4.5).
        most = 0 if self.has_lossless else 12
        offsets = [self.pick.randint(-most, most), self.pick.randint(-most, most)]
        bits.se(offsets[0])
        bits.flag(self.has_deblocking), bits.flag(self.is_apart), bits.put("0")
        bits.flag(self.has_eight)
        bits.flag(has_lists := self.pick.random() < 0.4)
        if has_lists:
            self.scales(bits, 6 + (6 if self.format == 3 else 2) * self.has_eight)
        bits.se(offsets[1])
        return bits.unit(8)

    def named(self):
        """All that a slice can name: frames of which others need both fields, or single fields. Each comes with which field
        it is, or None."""
        if self.parity is None:
            return [(entry, None) for entry in self.kept if entry.roles[0] == entry.roles[1]]
        return [(entry, field) for entry in self.kept for field in (0, 1) if entry.roles[field] is not None]

    def name(self, item):
        """The number that a slice has for one (section 8.2.4.1)."""
        entry, field = item
        role = entry.roles[field or 0]
        number = entry.number if role == "short" else role
        return number if field is None else 2 * number + (field == self.parity)

    def own_name(self):
        return self.number if self.parity is None else 2 * self.number + 1

    def give(self, item, role):
        """Changes what one is kept for."""
        entry, field = item
        for number in (0, 1) if field is None else (field,):
            entry.roles[number] = role

    def free(self, is_free, but=None):
        """Forgets all fields whose index is no longer used, but not those of one frame."""
        for entry in self.kept:
            if entry is not but:
                entry.roles = [None if isinstance(role, int) and is_free(role) else role for role in entry.roles]
        self.tidy()

    def tidy(self):
        self.kept = [entry for entry in self.kept if entry.roles != [None, None]]

    def keep(self, entry):
        """Keeps a picture after the oldest one is gone, if there are too many."""
        while len(self.kept) >= max(self.references, 1):
            self.kept.remove(min((kept for kept in self.kept if kept.has_short()), key=lambda kept: kept.number))
        self.kept.append(entry)

    def marks(self, bits, own):
        """Says which pictures are not needed any more, and which are needed for long."""
        pick, parity = self.pick, self.parity
        is_second = own in self.kept
        # After this, numbers start again. The next one, which is 1 or more, has to be another one, or both look like
        # one picture. FFmpeg shows this one before others that wait to be shown if it comes before them in their order.
        if parity is None and own.number % 16 != 1 and self.is_latest and pick.random() < 0.05:
            bits.ue(5, 0)
            # FFmpeg still counts the numbers that have wrapped around before (section 8.2.1.2), so that times differ
            # where they don't follow evenly from the numbers.
            self.has_two = self.has_two and (self.order != 1 or own.number < 16)
            self.before_restart = own.number % 16
            self.number = own.number = 0
            self.is_restart = True
            own.roles = ["short", "short"]
            self.kept = [own]
            return
        most, long = None, None
        for _ in range(pick.randrange(4)):
            others = [item for item in self.named() if item[0] is not own]
            short = [item for item in others if item[0].has_short()]
            kind = pick.choice([1, 2, 3, 4, 6])
            if kind == 1 and short:
                self.forget(bits, pick.choice(short))
            elif kind == 2 and len(short) < len(others):
                self.forget(bits, pick.choice([item for item in others if item not in short]))
            elif kind == 3 and self.most_long:
                # Both fields of a frame get the same index.
                short = [item for item in short if item[0].is_there]
                short = [item for item in short if item[0].is_alone or item[0].roles == ["short", "short"]]
                index = pick.randrange(self.most_long)
                if not short or index == long:
                    continue
                entry = pick.choice(short)[0]
                items = [item for item in short if item[0] is entry]
                pick.shuffle(items)
                for item in items:
                    self.lengthen(bits, item, index)
            elif kind == 4 and most is None and long is None:
                self.most_long = most = pick.randint(0, self.references)
                bits.ue(4, most)
                self.free(lambda index: index >= most)
            elif kind == 6 and long is None and self.most_long and (is_second or own.is_alone or parity is None):
                # If both fields of a pair say so for themselves, FFmpeg forgets the first one.
                long = pick.randrange(self.most_long)
                if is_second:
                    self.forget(bits, (own, 1 - parity))
                bits.ue(6, long)
                self.free(lambda index: index == long)
        while not is_second and len(self.kept) >= self.references:
            entry = pick.choice(self.named())[0]
            for item in [item for item in self.named() if item[0] is entry]:
                self.forget(bits, item)
        bits.ue(0)
        self.give((own, parity), "short" if long is None else long)
        if own not in self.kept:
            self.kept.append(own)

    def lengthen(self, bits, item, index):
        """Keeps one for long."""
        bits.ue(3, self.own_name() - self.name(item) - 1, index)
        self.free(lambda other: other == index, item[0])
        self.give(item, index)

    def forget(self, bits, item):
        if item[0].has_short():
            bits.ue(1, self.own_name() - self.name(item) - 1)
        else:
            bits.ue(2, self.name(item))
        self.give(item, None)
        self.tidy()

    def can_be_whole(self):
        """Whether the next picture can be a frame, which can't forget others of which only one field is still needed."""
        return sum(None in entry.roles for entry in self.kept) < max(self.references, 1)

    def ordered(self, slice, number):
        """The pictures that others can depend on, in the order that a list of a slice starts with (section 8.2.4.2)."""
        # A frame needs both fields.
        enough = all if self.parity is None else any
        long = [entry for entry in self.kept if enough(isinstance(role, int) for role in entry.roles)]
        long.sort(key=lambda entry: max(role for role in entry.roles if role is not None))
        short = [entry for entry in self.kept if enough(role == "short" for role in entry.roles)]
        if slice == "P":
            short.sort(key=lambda entry: -entry.number)
        else:
            before = sorted((entry for entry in short if entry.order <= self.now), key=lambda entry: -entry.order)
            after = sorted((entry for entry in short if entry.order > self.now), key=lambda entry: entry.order)
            short = after + before if number else before + after
        if self.parity is None:
            return [(entry, None) for entry in short + long]
        return self.in_turn(short) + self.in_turn(long)

    def in_turn(self, entries):
        """The fields of these frames: one like the current one and one of the other kind in turn, as long as there are both
        (section 8.2.4.2.5)."""
        own, other = [
            [(entry, field) for entry in entries if entry.roles[field] is not None]
            for field in (self.parity, 1 - self.parity)
        ]
        count = min(len(own), len(other))
        return [item for pair in zip(own, other) for item in pair] + own[count:] + other[count:]

    def lists(self, bits, slice):
        """The pictures that a slice counts, and how it says so (sections 8.2.4.2 and 8.2.4.3)."""
        pick = self.pick
        usual = list(self.usual[: 1 + (slice == "B")])
        counts = usual
        if pick.random() < 0.5:
            counts = [pick.randint(1, len(self.named()) + 2) for _ in usual]
        bits.flag(counts != usual)
        if counts != usual:
            bits.ue(*(count - 1 for count in counts))
        there = [item for item in self.named() if item[0].is_there]
        lists = []
        for number, count in enumerate(counts):
            all = self.ordered(slice, number)
            if number and len(all) > 1 and all == self.ordered(slice, 0):
                all[:2] = all[1], all[0]
            all = (all + [None] * count)[:count]
            moves = pick.randint(1, count) if pick.random() < 0.5 else 0
            if not any(item and item[0].is_there for item in all):
                moves = max(moves, 1)
            bits.flag(moves)
            before = self.own_name()
            for place in range(moves):
                item = pick.choice(there)
                name = self.name(item)
                if item[0].has_short():
                    step = name - before
                    around = 16 if self.parity is None else 32
                    bits.ue(int(step > 0) if step else pick.randrange(2), (abs(step) or around) - 1)
                    before = name
                else:
                    bits.ue(2, name)
                rest = [other for other in all[place:] if other != item]
                all = (all[:place] + [item] + rest)[:count]
            if moves:
                bits.ue(3)
            lists.append(all)
        return lists

    def weights(self, bits, counts):
        """What the samples from each picture are multiplied with, and what is added."""
        pick = self.pick
        shifts = [pick.randint(0, 7) for _ in range(2)]
        bits.ue(*shifts[: 1 + (self.format > 0)])
        # With two lists, two factors may add up to 128 at most, or 127 if the shift is 7. If nothing is said about a
        # picture, its factor is 128 then, and so all of the other list have to be negative.
        least, most = (-64, 63) if len(counts) > 1 else (-128, 127)
        usual = pick.choice([None, 0, 1])
        for number, count in enumerate(counts):
            for _ in range(count):
                for shift, planes in zip(shifts, (1, 2) if self.format else (1,)):
                    is_large = len(counts) > 1 and shift == 7
                    is_there = pick.random() < 0.6
                    if is_large:
                        is_there = number != usual
                    bits.flag(is_there)
                    for _ in range(planes * is_there):
                        near = pick.random() < 0.7
                        limit = -1 if is_large and usual is not None else most
                        factor = pick.randint(least, limit)
                        if near:
                            factor = min(max((1 << shift) + pick.randint(-3, 3), least), limit)
                        bits.se(factor, pick.randint(-10, 10) if near else pick.randint(-128, 127))

    def can_scale(self, lists):
        """Whether blocks can move like those of the next picture. The first list needs all pictures that those come
        from (section 8.4.1.2.3). FFmpeg finds them by their number, so no two may have the same, and only knows the lists
        of the last slice there."""
        there = {item for item in lists[0] if item}
        numbers = {(entry.number % 16, field) for entry, field in there}
        next, field = lists[1][0]
        # That of a frame that is coded as fields can be either.
        slices = next.lists if field is None and next.has_fields else [next.lists[field or 0]]
        sources = {item for lists in slices for slice in lists for all in slice for item in all if item}
        if next.has_pairs and self.parity is not None:
            # Its macroblocks can come from either field.
            sources = {(entry, number) for entry, _ in sources for number in (0, 1)}
        elif field is None or not next.has_fields:
            # A frame counts instead of its fields, or its field that is like the current one.
            sources = {(entry, self.parity) for entry, _ in sources}
        return sources <= there and len(numbers) == len(there) and all(len(lists) == 1 for lists in slices)

    def picture(self, is_idr):
        pick = self.pick
        # Two pictures after each other that no other needs would look like one where their order is not stored.
        is_needed = self.references > 0 and (self.order > 0 and not self.was_needed or pick.random() < 0.8)
        is_needed = is_idr or is_needed
        shorts = [entry.number for entry in self.kept if entry.has_short()]
        # How far the number can go before it is that of a picture that is still kept.
        room = min(shorts, default=self.number) + 15 - self.number
        if self.references == 0 or room == 0:
            is_idr = is_needed = True
        has_missing = False
        if is_idr:
            self.kept, self.number, self.most_long = [], 0, 0
            self.idrs += 1
            self.base, self.group, self.latest = 0, [0], -1
        else:
            # FFmpeg leaves out the first number that is missing after a picture that no other needs, and does not see
            # that numbers start again among those that are missing if the order of pictures follows from them.
            if self.order:
                room = min(room, 16 - self.number % 16)
            has_place = shorts or len(self.kept) < self.references
            # And it doesn't see at all that some are missing after a single field, and before a field it only keeps
            # one field of each.
            has_place = has_place and self.can_be_alone and self.can_be_whole()
            if self.has_gaps and self.was_needed and room > 1 and has_place and pick.random() < 0.2:
                has_missing = True
                missing = pick.randrange(1, room)
                for _ in range(missing if self.number + missing + 1 != self.before_restart else 0):
                    self.number += 1
                    self.keep(Entry(self.number, False))
            self.number += self.was_needed
        if not self.group:
            # So many pictures come in any order, and all of them after those before.
            self.group = [self.base + 1 + place for place in range(self.reordered + 1)]
            pick.shuffle(self.group)
            self.base += self.reordered + 1
        place = self.group.pop(0)
        self.is_latest = place > self.latest
        self.latest = max(self.latest, place)
        self.was_needed = is_needed
        own, self.is_restart, self.before_restart = Entry(self.number), False, None
        own.has_fields = self.has_fields and not has_missing and (pick.random() < 0.6 or not self.can_be_whole())
        if own.has_fields:
            # Either field comes first. The other one may be missing, but the next picture must not look like it.
            # FFmpeg changes what it does with them if there is a second one before the next pair, and does not see that
            # times start again with one.
            can_be_alone = is_needed and self.can_be_alone and (not is_idr or not self.shown)
            own.is_alone = can_be_alone and pick.random() < 0.1
            self.can_be_alone = not own.is_alone
            first = pick.randrange(2)
            if is_idr and self.shown and self.shown[-1][-1]:
                # FFmpeg would take it for the missing field of the picture before, if that has the same number.
                first = self.parity
            if own.is_alone and self.later:
                # Another picture could have the time of its bottom field.
                first = 0
            is_later = pick.randrange(2)
            for number, self.parity in enumerate([first] if own.is_alone else [first, 1 - first]):
                self.now = self.moment(place, is_needed)
                self.now += (number == is_later) if self.order == 0 else self.later * self.parity
                self.part(own, is_idr and number == 0, is_needed)
                own.orders[self.parity] = self.now
        else:
            self.parity = None
            self.now = self.moment(place, is_needed)
            self.part(own, is_idr, is_needed)
            own.orders = [self.now, self.now + self.later]
        self.starts += is_idr
        self.shown.append((self.starts, own.order, own.is_alone))
        if self.is_restart:
            self.base, self.group, self.latest, own.is_restart = 0, [], 0, True
            self.starts += 1

    def part(self, own, is_idr, is_needed):
        """A frame or a field."""
        pick, is_field = self.pick, self.parity is not None
        own.has_pairs = self.has_pairs and not is_field
        # Of macroblocks, or pairs of them.
        size = self.width * self.height * (1 + (self.has_fields and not is_field and not own.has_pairs))
        self.macroblocks = [None] * size
        marks, is_second = Bits(), own in self.kept
        # See `marks`.
        can_be_long = own.is_alone or not is_field
        if is_idr:
            marks.flag(False), marks.flag(is_long := self.references > 0 and can_be_long and pick.random() < 0.2)
            self.most_long = int(is_long)
        # What the slices refer to are the pictures before these marks.
        before = self.kept, self.number, [list(entry.roles) for entry in self.kept]
        self.kept = list(self.kept)
        if is_idr:
            self.give((own, self.parity), 0 if is_long else "short")
            self.kept.append(own)
        elif is_needed:
            is_full = not is_second and len(self.kept) >= self.references
            has_marks = pick.random() < 0.4 and not (is_full and not self.named())
            if is_second:
                has_marks = has_marks and pick.random() < 0.7
            elif is_full and not any(entry.has_short() for entry in self.kept):
                # Then the stream has to say which one goes.
                has_marks = True
            marks.flag(has_marks)
            if has_marks:
                self.marks(marks, own)
            else:
                if not is_second:
                    self.keep(own)
                self.give((own, self.parity), "short")
        after = self.kept, self.number, [list(entry.roles) for entry in self.kept]
        own_roles = own.roles
        own.roles = [None, None]
        self.recall(before)

        starts = sorted({0, *(pick.randrange(size) for _ in range(pick.choice([0, 0, 1, 4])))})
        # FFmpeg doesn't know when a frame would be shown that is left out, nor that numbers and times start again with a
        # picture itself, and not after it (section 8.2.1). Where a P and a B slice meet, it only compares
        # the first list to find out how much to smooth. What counts is the pictures, in any list (section 8.7.2.1).
        has_two = self.has_two and all(entry.is_there and not entry.is_restart for entry in self.kept)
        has_both = self.has_deblocking and pick.random() < 0.3
        # FFmpeg takes pictures that are kept for long for the same one when it smooths, if their numbers are not lower
        # than how many there are.
        long = {role for entry in self.kept for role in entry.roles if isinstance(role, int)}
        can_differ = sum(number >= len(long) for number in long) < 2
        # It also takes a first field for one that is shown when the earlier one of the pair is (section 8.2.4.2.4).
        has_two = has_two and not (is_second and own.order > self.now)
        others = ["P"] if not has_two else ["P", "B", "B"] if has_both else [pick.choice("PBB")]
        # And it puts frames in the lists of a frame of which only one field is still needed.
        is_whole = is_field or all(None not in entry.roles for entry in self.kept)
        has_others = can_differ and is_whole and any(entry.is_there for entry, _ in self.named())
        for index, (start, end) in enumerate(zip(starts, starts[1:] + [size])):
            slice, lists = "I", []
            if self.has_inter and has_others and pick.random() < 0.85:
                slice = pick.choice(others)
            bits = Bits()
            bits.ue(start, "PBI".index(slice), 0), bits.u(4, self.number % 16)
            if self.has_fields:
                bits.flag(is_field)
                if is_field:
                    bits.flag(self.parity)
            if is_idr:
                bits.ue(self.idrs % 2)
            if self.order == 0:
                bits.u(6, self.now % 64)
            if slice != "I":
                told = Bits()
                lists = self.lists(told, slice)
                places = [[index for index, item in enumerate(all) if item and item[0].is_there] for all in lists]
                self.there, self.most = places, [len(all) - 1 for all in lists]
                self.has_direct = all(0 in places for places in self.there)
                if slice == "B":
                    self.is_spatial = not self.has_direct or not self.can_scale(lists) or pick.random() < 0.5
                    bits.flag(self.is_spatial)
                bits.put("".join(told.all))
                if self.is_weighted if slice == "P" else self.mix == 1:
                    self.weights(bits, [len(all) for all in lists])
            own.lists[self.parity or 0].add(tuple(map(tuple, lists)))
            if is_needed:
                bits.put("".join(marks.all))
            table = 0
            if slice != "I":
                table = 1
                if self.writer.has_contexts:
                    table = pick.randint(1, 3)
                    bits.ue(table - 1)
            low = not self.has_plane and self.pick.random() < 0.6
            lowest = -self.below + (self.has_lossless and self.has_plane)
            quantizer = lowest if low else self.pick.randint(lowest, 51)
            bits.se(quantizer - self.quantizer)
            if self.has_deblocking:
                edges = pick.randrange(1 if len(others) > 1 else 0, 3) if self.has_smoothing else 1
                bits.ue(edges)
                if edges != 1:
                    bits.se(self.pick.randint(-6, 6), self.pick.randint(-6, 6))
            writer = self.writer(bits, quantizer, table, slice, is_field)
            for address in range(start, end):
                write = self.pair if own.has_pairs else self.single
                quantizer = write(writer, address, index, quantizer)
                writer.end(address + 1 == end)
            importance = pick.randint(1, 3) if is_needed else 0
            unit = bits.unit(5 if is_idr else 1, writer.has_contexts, importance)
            if writer.has_contexts and self.pick.random() < 0.1:
                # An encoder may have to make a slice longer (`cabac_zero_words`).
                unit += b"\0\0\3" * self.pick.randint(1, 3)
            self.units.append(unit)
        own.roles = own_roles
        self.recall(after)

    def recall(self, state):
        """Goes back to which pictures were kept, under which number, and what for."""
        self.kept, self.number, roles = state
        for entry, roles in zip(self.kept, roles):
            entry.roles = list(roles)

    def moment(self, place, is_needed):
        """When the picture is shown, next to the others (section 8.2.1)."""
        if self.order == 0:
            return 2 * place
        if self.order == 2:
            return 2 * self.number - (not is_needed)
        count = self.number - (not is_needed and self.number > 0)
        return count // 3 * 9 + [0, 2, 6][count % 3] + (not is_needed)

    def near(self, address, number):
        """The macroblocks or pairs of the same slice on the left, above, and above on both sides."""
        x, width = address % self.width, self.width
        offsets = [(x > 0, 1), (True, width), (x > 0, width + 1), (x + 1 < width, width - 1)]
        found = []
        for is_there, offset in offsets:
            other = self.macroblocks[address - offset] if is_there and address >= offset else None
            first = other[0] if isinstance(other, list) else other
            found.append(other if other and first.slice == number else None)
        return found

    def single(self, writer, address, number, quantizer):
        """A macroblock that isn't one of a pair."""
        near = self.near(address, number)
        own = self.macroblocks[address] = Macroblock(number)
        if writer.slice != "I":
            own.is_inter = own.is_skipped = self.has_direct and self.pick.random() < 0.25
            writer.skip(near, own.is_skipped)
        return quantizer if own.is_skipped else self.macroblock(writer, own, near, quantizer)

    def pair(self, writer, address, number, quantizer):
        """Two macroblocks, one above the other or each with every second row (section 7.3.4)."""
        pick = self.pick
        left, above, corner, _ = self.near(address, number)
        others = [pair[0].is_field for pair in (left, above) if pair]
        # What holds as long as nothing is said about it.
        usual = others[0] if others else False
        skipped = [writer.slice != "I" and self.has_direct and pick.random() < 0.3 for _ in range(2)]
        is_field = usual if all(skipped) else pick.random() < 0.5
        is_told = False
        pair = [Macroblock(number, is_field), Macroblock(number, is_field)]
        self.macroblocks[address] = pair

        def near(is_field, is_bottom):
            """What the macroblock sees on the left, above and in the corner if it is one of these."""
            if is_bottom and not is_field:
                # The row above it is the last one of the other macroblock, or in the middle of a field.
                return [left and Left(left, False, 1, self.format), pair[0], left and left[left[0].is_field], None]
            over, before = [
                other and other[1 if is_bottom or not is_field else 1 - other[0].is_field] for other in (above, corner)
            ]
            return [left and Left(left, is_field, is_bottom, self.format), over and over.seen(is_field), before, None]

        for is_bottom, own in enumerate(pair):
            if writer.slice != "I":
                own.is_inter = own.is_skipped = skipped[is_bottom]
                writer.skip(near(is_field if is_told else usual, is_bottom), own.is_skipped)
                if own.is_skipped:
                    continue
            if not is_told:
                writer.field(sum(others), is_field)
                writer.turn(is_field)
                is_told = True
            quantizer = self.macroblock(writer, own, near(is_field, is_bottom), quantizer)
        return quantizer

    def macroblock(self, writer, own, near, quantizer):
        """All of a macroblock after whether it is skipped."""
        pick = self.pick
        color = {1: 2, 2: 4}.get(self.format, 0)
        alike = 3 if self.format == 3 else 1
        # Whether only one of two macroblocks on the left can be used. Then FFmpeg takes the wrong one for the corner of a
        # block of 8x8, predicts color with 16 rows from samples that can't be used, and with 8 rows always from means, even
        # if the stream says to go on with the row above (section 8.3.4).
        others = near[0].firsts + [other for all in near[0].all for other in all] if near[0] else []
        is_half = self.is_apart and len({other.is_inter for other in others}) > 1
        if writer.slice != "I" and (pick.random() < 0.75 or is_half and self.format == 2):
            return self.inter(writer, own, near, quantizer)
        kind = pick.choice([4, 4, 4, 8, 8, 8, 16, 16, 16] + [0] * self.has_samples)
        if kind == 8 and (is_half or not self.has_eight):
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
        # Those that depend on other pictures can be out of bounds.
        left, above, corner, _ = near
        above, corner = [None if other and other.is_inter and self.is_apart else other for other in (above, corner)]
        # For each row of blocks, whether what is on its left is there.
        beside = [bool(left) and not (self.is_apart and any(other.is_inter for other in all)) for all in (left.all if left else [()] * 4)]
        # FFmpeg adds differences without loss to the row above after smoothing it. Pictures are predicted from what is
        # not smoothed (section 8.3).
        has_vertical = above and not (self.has_lossless and self.has_smoothing)
        has_plane = self.has_plane and all(beside) and above and corner
        whole = [2] + [0] * bool(has_vertical) + [1] * all(beside) + [3] * bool(has_plane)
        luma = pick.choice([0, 0, 15] if kind == 16 else range(16))
        pattern = luma + 16 * (pick.randrange(3) if color else 0)
        own.pattern = pattern
        if kind == 16:
            writer.kind(near, 1 + pick.choice(whole) + 4 * (pattern // 16) + 12 * (luma > 0))
        else:
            writer.kind(near, 0)
            if self.has_eight:
                writer.has_eight(near, kind == 8)
            self.modes(writer, own, (left, above, corner), beside, kind)
        if color:
            # The numbers of the modes are others than for luma.
            own.color_mode = {2: 0, 1: 1, 0: 2, 3: 3}[2 if is_half else pick.choice(whole)]
            writer.color_mode(near, own.color_mode)
        if kind != 16:
            writer.pattern(near, pattern, color > 0, False)
        return self.frequencies(writer, own, near, quantizer)

    def frequencies(self, writer, own, near, quantizer):
        """The levels of a macroblock and how its quantizer changes. Says what that is then."""
        pick, kind, pattern, luma = self.pick, own.kind, own.pattern, own.pattern % 16
        color = {1: 2, 2: 4}.get(self.format, 0)
        alike = 3 if self.format == 3 else 1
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

    def inter(self, writer, own, near, quantizer):
        """A macroblock that depends on other pictures."""
        pick = self.pick
        own.is_inter = True
        is_first, can_be_small = False, False
        if writer.slice == "P":
            kind = pick.randrange(4)
            parts = PARTS[kind]
            divisions = [pick.choice([0, 0, 1, 2, 3]) if kind == 3 else 0 for _ in parts]
            if pick.random() < 0.3:
                divisions = [0] * len(divisions)
            uses = [(0,)] * len(parts)
            # There is another number for four blocks that all depend on the first picture.
            is_first = kind == 3 and 0 in self.there[0] and not writer.has_contexts and pick.random() < 0.3
            writer.inter(near, kind + is_first, divisions if kind == 3 else [])
        else:
            kind = pick.choice([0, pick.randint(1, 3), pick.randint(4, 21), 22, 22])
            if kind == 0 and not self.has_direct:
                kind = 1
            quarters = []
            if kind == 0:
                own.is_direct, can_be_small, parts, divisions, uses = True, not self.has_coarse, [], [], []
            elif kind < 22:
                parts, uses = KINDS[kind - 1]
                parts, uses = PARTS[parts], [USES[which] for which in uses]
                divisions = [0] * len(parts)
            else:
                parts = PARTS[3]
                is_whole = pick.random() < 0.3
                most = 3 if is_whole else 12
                quarters = [pick.randint(int(not self.has_direct or pick.random() < 0.7), most) for _ in parts]
                can_be_small = 0 in quarters and not self.has_coarse
                divisions = [QUARTERS[quarter - 1][0] if quarter else 0 for quarter in quarters]
                uses = [USES[QUARTERS[quarter - 1][1]] if quarter else () for quarter in quarters]
            writer.inter(near, kind, quarters)
        left, above = near[:2]

        def around(name, number, x, y, none):
            """What is known about the blocks on the left and above in a list."""
            all = getattr(own, name)[number]
            before = all[4 * y + x - 1] if x else getattr(left, name)[number][4 * y + 3] if left else none
            return before, all[4 * y + x - 4] if y else getattr(above, name)[number][12 + x] if above else none

        def fill(name, number, x, y, width, height, value):
            for row in range(y, y + height):
                getattr(own, name)[number][4 * row + x : 4 * row + x + width] = [value] * width

        all_there, all_most = self.there, self.most
        if own.is_field:
            # Each frame counts as two fields.
            all_there = [[2 * index + field for index in there for field in (0, 1)] for there in all_there]
            all_most = [2 * most + 1 for most in all_most]
        for number, (there, most) in enumerate(zip(all_there, all_most)):
            for (x, y, width, height), used in zip(parts, uses):
                if number not in used:
                    continue
                index = 0 if is_first else pick.choice(there)
                if most and not is_first:
                    writer.index(around("indices", number, x, y, 0), index, most)
                fill("indices", number, x, y, width, height, index)
        for number in range(len(self.there)):
            for (x, y, width, height), division, used in zip(parts, divisions, uses):
                if number not in used:
                    continue
                across, down = [(width, height), (2, 1), (1, 2), (1, 1)][division]
                for row in range(y, y + height, down):
                    for column in range(x, x + width, across):
                        most = pick.choice([0, 1, 3, 8, 8, 40, 40, 100, 1000])
                        change = pick.randint(-most, most), pick.randint(-most, most)
                        near_changes = around("changes", number, column, row, (0, 0))
                        writer.change([sum(sizes) for sizes in zip(*near_changes)], change)
                        fill("changes", number, column, row, across, down, tuple(map(abs, change)))
        color = {1: 2, 2: 4}.get(self.format, 0)
        own.pattern = pick.choice([0, 15, pick.randrange(16)]) + 16 * (pick.randrange(3) if color else 0)
        writer.pattern(near, own.pattern, color > 0, True)
        if self.has_eight and own.pattern % 16 and not any(divisions) and not can_be_small:
            own.kind = pick.choice([4, 8])
            writer.has_eight(near, own.kind == 8)
        return self.frequencies(writer, own, near, quantizer)

    def modes(self, writer, own, near, beside, kind):
        left, above, corner = near
        for x, y in PLACES if kind == 4 else [(0, 0), (2, 0), (0, 2), (2, 2)]:
            has_left, has_above = x > 0 or all(beside[y : y + kind // 4]), y > 0 or above
            has_corner = corner if x == y == 0 else has_above if y == 0 else beside[y - 1] if x == 0 else True
            # The mode on the left counts if the macroblock with the first sample does.
            is_known = x > 0 or left and not (self.is_apart and left.firsts[y].is_inter)
            modes = [2] + [0, 3, 7] * bool(has_above) + [1, 8] * bool(has_left)
            modes += [4, 5, 6] * bool(has_left and has_above and has_corner)
            mode = self.pick.choice(modes)
            expected = 2
            if is_known and has_above:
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
        return self.missing(own, left), self.missing(own, above)

    def missing(self, own, count):
        """With contexts, a block that isn't there counts as one without levels in a macroblock that is not intra."""
        return 0 if count is None and own.is_inter and self.writer.has_contexts else count

    def dc(self, writer, own, near, plane, levels, kind):
        """The DC levels of a macroblock."""
        if writer.has_contexts:
            counts = [self.missing(own, other and other.dc[plane]) for other in near[:2]]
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
            # Without loss, no sample may be out of range (section 8.5.1), so those before it stay away from the ends,
            # also in the pictures before. If one gets there all the same, we clip, and FFmpeg wraps around.
            most = 1 << (self.bits + (5 if self.has_plane else 2 - self.has_inter - self.has_fields))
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
                if is_outside and other and other.firsts[0 if index else y].kind in (4, 16):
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
        # FFmpeg doesn't show a field whose other one is missing. It only uses it for others.
        alone = [is_alone for *_, is_alone in sorted(stream.shown)]
        if len(pictures) == len(alone):
            pictures = [picture for picture, is_alone in zip(pictures, alone) if not is_alone]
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
