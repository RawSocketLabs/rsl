#!/usr/bin/env python3
"""Checks what media-av1 reads from the headers of AV1 streams.

    cargo build --release --offline -p media-av1 --example headers
    python3 -B media/scripts/av1check.py target/release/examples/headers NEW_FOLDER [FILE...] [--random COUNT] [--seed N]
    python3 -B media/scripts/av1check.py --clip FILE SEED...

The files are of any kind that ffmpeg reads, or streams that end in `.obu`. With `--random`, it makes streams whose headers
use everything the format has, which no encoder does, half of them with headers that break a rule. Streams that turn out
wrong stay in the folder.

With `--clip`, it writes some of these one after another into a file for the crate's own tests, and prints the checksum
that they need. Those of even seeds break no rule.

The headers are also read here, by functions that follow the syntax tables of the AV1 specification line by line (`Model`).
Their result has to be the one that the crate's example prints. What they read has to be what ffmpeg's `trace_headers` says
of the same stream, bit by bit. ffmpeg is left out for streams that break rules, as it stops at the first error.

Plain `python3` is enough, as only the standard library is used.
"""

import argparse
import concurrent.futures
import pathlib
import random
import re
import struct
import subprocess
import sys
import zlib

KEY, INTER, INTRA_ONLY, SWITCH = range(4)
NONE = 7
IDENTITY, TRANSLATION, ROTZOOM, AFFINE = range(4)

# The numbers of the units.
SEQUENCE, DELIMITER, FRAME_HEADER, TILE_GROUP, METADATA, FRAME, REDUNDANT = range(1, 8)
TILE_LIST, PADDING = 8, 15

# How often a random bit is 1 where half of the time would hide other things.
RARE = {
    "show_existing_frame": 0.15,
    "still_picture": 0.1,
    "reduced_still_picture_header": 0.5,
    "disable_cdf_update": 0.2,
    "apply_grain": 0.7,
    "timing_info_present_flag": 0.4,
    "is_global": 0.3,
    "found_ref": 0.3,
    "enable_order_hint": 0.8,
    "delta_coded": 0.2,
    "feature_enabled": 0.2,
    "mono_chrome": 0.2,
    "allow_intrabc": 0.3,
    "show_frame": 0.6,
    "error_resilient_mode": 0.3,
    "frame_id_numbers_present_flag": 0.3,
}


class Bad(Exception):
    """A header breaks a rule."""


class Given:
    """The bits of a unit."""

    def __init__(self, data):
        self.bits = "".join(f"{byte:08b}" for byte in data)
        self.at = 0

    def take(self, count, name, _):
        if self.at + count > len(self.bits):
            raise Bad("too short")
        bits = self.bits[self.at : self.at + count]
        self.at += count
        return bits


class Made:
    """Bits that are made up while they are read. If they are `usual`, only values that break no rule are taken where the
    reader names some."""

    def __init__(self, rng, usual):
        self.rng = rng
        self.usual = usual
        self.bits = ""
        self.at = 0

    def take(self, count, name, choices):
        if count == 0:
            return ""
        if choices and (self.usual or self.rng.random() < 0.97):
            value = self.rng.choice(list(choices))
        elif count == 1:
            value = int(self.rng.random() < RARE.get(name, 0.5))
        elif self.rng.random() < 0.2:
            value = self.rng.choice([0, 1, (1 << count) - 1]) & ((1 << count) - 1)
        else:
            value = self.rng.getrandbits(count)
        bits = f"{value:0{count}b}"
        assert len(bits) == count, (name, value)
        self.bits += bits
        self.at += count
        return bits


class Some:
    """An `Option` that has something."""

    def __init__(self, value):
        self.value = value


class Struct:
    """A struct, as Rust prints it."""

    def __init__(self, name, **fields):
        self.name, self.fields = name, fields


def show(value):
    """What Rust prints for a value with `{:?}`. Texts are the names of variants."""
    if isinstance(value, bool):
        return str(value).lower()
    if isinstance(value, Some):
        return f"Some({show(value.value)})"
    if isinstance(value, Struct):
        fields = ", ".join(f"{name}: {show(field)}" for name, field in value.fields.items())
        return f"{value.name} {{ {fields} }}"
    if isinstance(value, (list, tuple)):
        return "[" + ", ".join(map(show, value)) + "]"
    return str(value)


def option(value):
    return None if value is None else Some(value)


def tile_log2(size, target):
    k = 0
    while (size << k) < target:
        k += 1
    return k


class Reader:
    """Reads syntax elements, and keeps a list of them."""

    def __init__(self, source):
        self.source = source
        self.log = []

        # Whether this makes a header for ffmpeg, which gets some rare ones wrong.
        self.is_usual = isinstance(source, Made) and source.usual

    def f(self, count, name, choices=None):
        start = self.source.at
        bits = self.source.take(count, name.split("[")[0], choices)
        value = int(bits, 2) if bits else 0
        if count:
            self.log.append((start, name, bits, value))
        return value

    def join(self, first, name, value):
        """Makes one element of all since the `first`, as ffmpeg does."""
        parts = self.log[first:]
        self.log[first:] = [(parts[0][0], name, "".join(part[2] for part in parts), value)] if parts else []
        return value

    def su(self, count, name):
        value = self.f(count, name)
        if value & (1 << (count - 1)):
            value -= 1 << count
        first = len(self.log) - 1
        return self.join(first, name, value)

    def ns(self, n, name):
        first = len(self.log)
        w = n.bit_length()
        m = (1 << w) - n
        v = self.f(w - 1, name)
        if v >= m:
            v = (v << 1) - m + self.f(1, name)
        return self.join(first, name, v)

    def uvlc(self, name):
        first = len(self.log)
        zeros = 0
        while zeros < 32 and not self.f(1, name, [0, 0, 0, 1]):
            zeros += 1
        value = (1 << 32) - 1 if zeros >= 32 else self.f(zeros, name) + (1 << zeros) - 1
        return self.join(first, name, value)

    def increments(self, least, most, name):
        first = len(self.log)
        value = least
        while value < most and self.f(1, name):
            value += 1
        return self.join(first, name, value)

    def align(self):
        while self.source.at % 8:
            if self.f(1, "zero_bit", [0]):
                raise Bad("zero_bit")

    def trailing(self):
        if not self.f(1, "trailing_one_bit", [1]):
            raise Bad("trailing_one_bit")
        while self.source.at % 8:
            if self.f(1, "trailing_zero_bit", [0]):
                raise Bad("trailing_zero_bit")
        rest = getattr(self.source, "rng", None) is None and self.source.bits[self.source.at :]
        if rest and "1" in rest:
            raise Bad("bytes after the end")


class Sequence:
    """`sequence_header_obu`. The attributes have the names of the specification."""

    def __init__(self, r):
        f = r.f
        self.seq_profile = f(3, "seq_profile", [0, 0, 1, 2])
        if self.seq_profile > 2:
            raise Bad("seq_profile")
        self.still_picture = f(1, "still_picture")
        self.reduced = f(1, "reduced_still_picture_header", None if self.still_picture else [0])
        if self.reduced and not self.still_picture:
            raise Bad("reduced_still_picture_header")
        self.timing = self.model = None
        self.has_delay = False
        self.points = []
        if self.reduced:
            self.points.append(dict(idc=0, level=f(5, "seq_level_idx[0]"), tier=0, model=0, delay=None))
        else:
            if f(1, "timing_info_present_flag"):
                self.timing_info(r)
                if f(1, "decoder_model_info_present_flag"):
                    self.model = dict(delay=f(5, "buffer_delay_length_minus_1") + 1)
                    self.model["tick"] = f(32, "num_units_in_decoding_tick")
                    if self.model["tick"] == 0:
                        raise Bad("num_units_in_decoding_tick")
                    self.model["removal"] = f(5, "buffer_removal_time_length_minus_1") + 1
                    self.model["presentation"] = f(5, "frame_presentation_time_length_minus_1") + 1
            self.operating_points(r)
        width_bits = f(4, "frame_width_bits_minus_1") + 1
        height_bits = f(4, "frame_height_bits_minus_1") + 1
        self.width_bits, self.height_bits = width_bits, height_bits
        self.width = f(width_bits, "max_frame_width_minus_1") + 1
        self.height = f(height_bits, "max_frame_height_minus_1") + 1
        self.idLen = self.diffLen = None
        if not self.reduced and f(1, "frame_id_numbers_present_flag"):
            self.diffLen = f(4, "delta_frame_id_length_minus_2") + 2
            most = min(16 - self.diffLen - 1, 7)
            choices = range(most + 1) if most >= 0 else None
            self.idLen = self.diffLen + f(3, "additional_frame_id_length_minus_1", choices) + 1
            if self.idLen > 16:
                raise Bad("additional_frame_id_length_minus_1")
        self.use_128x128 = f(1, "use_128x128_superblock")
        self.filter_intra = f(1, "enable_filter_intra")
        self.intra_edge = f(1, "enable_intra_edge_filter")
        self.interintra = self.masked = self.warped = self.dual = 0
        self.enable_order_hint = self.jnt = self.ref_frame_mvs = 0
        self.force_tools = self.force_integer = 2
        self.OrderHintBits = 0
        if not self.reduced:
            self.interintra = f(1, "enable_interintra_compound")
            self.masked = f(1, "enable_masked_compound")
            self.warped = f(1, "enable_warped_motion")
            self.dual = f(1, "enable_dual_filter")
            self.enable_order_hint = f(1, "enable_order_hint")
            if self.enable_order_hint:
                self.jnt = f(1, "enable_jnt_comp")
                self.ref_frame_mvs = f(1, "enable_ref_frame_mvs")
            if not f(1, "seq_choose_screen_content_tools"):
                self.force_tools = f(1, "seq_force_screen_content_tools")
            if self.force_tools > 0 and not f(1, "seq_choose_integer_mv"):
                self.force_integer = f(1, "seq_force_integer_mv")
            if self.enable_order_hint:
                self.OrderHintBits = f(3, "order_hint_bits_minus_1") + 1
        self.enable_superres = f(1, "enable_superres")
        self.enable_cdef = f(1, "enable_cdef")
        self.enable_restoration = f(1, "enable_restoration")
        self.color_config(r)
        self.film_grain = f(1, "film_grain_params_present")
        r.trailing()

    def timing_info(self, r):
        tick = r.f(32, "num_units_in_display_tick")
        scale = r.f(32, "time_scale")
        if tick == 0 or scale == 0:
            raise Bad("timing_info")
        ticks = None
        if r.f(1, "equal_picture_interval"):
            ticks = r.uvlc("num_ticks_per_picture_minus_1") + 1
            if ticks == 1 << 32:
                raise Bad("num_ticks_per_picture_minus_1")
        self.timing = (tick, scale, ticks)

    def operating_points(self, r):
        f = r.f
        self.has_delay = f(1, "initial_display_delay_present_flag")
        for i in range(f(5, "operating_points_cnt_minus_1", [0, 0, 0, 1, 2, 5]) + 1):
            point = dict(tier=0, model=0, delay=None)
            point["idc"] = f(12, f"operating_point_idc[{i}]", None if i else [0, 0, 0, 0x103, 0x301, 0xF07])
            point["level"] = f(5, f"seq_level_idx[{i}]")
            if point["level"] > 7:
                point["tier"] = f(1, f"seq_tier[{i}]")
            if self.model:
                point["model"] = f(1, f"decoder_model_present_for_this_op[{i}]")
                if point["model"]:
                    f(self.model["delay"], f"decoder_buffer_delay[{i}]")
                    f(self.model["delay"], f"encoder_buffer_delay[{i}]")
                    f(1, f"low_delay_mode_flag[{i}]")
            if self.has_delay and f(1, f"initial_display_delay_present_for_this_op[{i}]"):
                point["delay"] = f(4, f"initial_display_delay_minus_1[{i}]") + 1
            if point["idc"] in [other["idc"] for other in self.points]:
                raise Bad("operating_point_idc")
            self.points.append(point)

    def color_config(self, r):
        f, profile = r.f, self.seq_profile
        high = f(1, "high_bitdepth")
        if profile == 2 and high:
            self.BitDepth = 12 if f(1, "twelve_bit") else 10
        else:
            self.BitDepth = 10 if high else 8
        self.mono = 0 if profile == 1 else f(1, "mono_chrome")
        self.primaries = self.transfer = self.matrix = 2
        if f(1, "color_description_present_flag"):
            is_srgb = isinstance(r.source, Made) and r.source.rng.random() < 0.3
            self.primaries = f(8, "color_primaries", [1] if is_srgb else None)
            self.transfer = f(8, "transfer_characteristics", [13] if is_srgb else None)
            self.matrix = f(8, "matrix_coefficients", [0] if is_srgb else None)
        self.ssx = self.ssy = 1
        self.position = self.separate_uv = 0
        if self.mono:
            self.color_range = f(1, "color_range")
            return
        if (self.primaries, self.transfer, self.matrix) == (1, 13, 0):
            self.color_range = 1
            self.ssx = self.ssy = 0
            if not (profile == 1 or (profile == 2 and self.BitDepth == 12)):
                raise Bad("sRGB")
        else:
            self.color_range = f(1, "color_range")
            if profile == 1:
                self.ssx = self.ssy = 0
            elif profile == 2:
                self.ssy = 0
                if self.BitDepth == 12:
                    self.ssx = f(1, "subsampling_x")
                    if self.ssx:
                        self.ssy = f(1, "subsampling_y")
            if self.matrix == 0 and (self.ssx or self.ssy):
                raise Bad("matrix_coefficients")
            if self.ssx and self.ssy:
                self.position = f(2, "chroma_sample_position", range(3))
        self.separate_uv = f(1, "separate_uv_delta_q")

    def text(self):
        force = lambda value: None if value == 2 else Some(bool(value))
        layout = "Gray" if self.mono else {(1, 1): "Yuv420", (1, 0): "Yuv422", (0, 0): "Yuv444"}[self.ssx, self.ssy]
        timing = self.timing and Struct("Timing", tick=self.timing[0], scale=self.timing[1], frame=option(self.timing[2]))
        model = self.model and Struct(
            "Model",
            tick=self.model["tick"],
            delay_bits=self.model["delay"],
            removal_bits=self.model["removal"],
            presentation_bits=self.model["presentation"],
        )
        points = [
            Struct(
                "Point",
                layers=point["idc"],
                level=point["level"],
                is_high_tier=bool(point["tier"]),
                has_model=bool(point["model"]),
                delay=option(point["delay"]),
            )
            for point in self.points
        ]
        color = Struct(
            "Color",
            primaries=self.primaries,
            transfer=self.transfer,
            matrix=self.matrix,
            range="Full" if self.color_range else "Limited",
        )
        ids = self.idLen and Struct("Ids", bits=self.idLen, difference_bits=self.diffLen)
        return show(
            Struct(
                "Sequence",
                profile=self.seq_profile,
                is_still=bool(self.still_picture),
                is_reduced=bool(self.reduced),
                timing=option(timing),
                model=option(model),
                has_initial_delay=bool(self.has_delay),
                points=points,
                width_bits=self.width_bits,
                height_bits=self.height_bits,
                width=self.width,
                height=self.height,
                ids=option(ids),
                has_large_blocks=bool(self.use_128x128),
                has_filter_intra=bool(self.filter_intra),
                has_intra_edge_filter=bool(self.intra_edge),
                has_inter_intra=bool(self.interintra),
                has_masked_compound=bool(self.masked),
                has_warped_motion=bool(self.warped),
                has_dual_filter=bool(self.dual),
                has_distance_weights=bool(self.jnt),
                has_projected_motion=bool(self.ref_frame_mvs),
                has_screen_content_tools=force(self.force_tools),
                has_integer_motion=force(self.force_integer),
                order_hint_bits=self.OrderHintBits,
                has_superres=bool(self.enable_superres),
                has_cdef=bool(self.enable_cdef),
                has_restoration=bool(self.enable_restoration),
                bits=self.BitDepth,
                layout=layout,
                siting=["Unspecified", "Left", "TopLeft", "Unspecified"][self.position],
                color=color,
                has_separate_chroma=bool(self.separate_uv),
                has_grain=bool(self.film_grain),
            )
        )


class Frame:
    """`uncompressed_header` for a new frame. The attributes have the names of the specification."""

    def __init__(self, r, model, layer):
        self.r, self.seq, self.model, self.layer = r, model.sequence, model, layer
        f, seq = r.f, self.seq
        self.presentation_time = None
        if seq.reduced:
            self.frame_type, self.show_frame, self.showable, self.resilient = KEY, 1, 0, 1
        else:
            choices = [KEY, INTRA_ONLY, INTER, INTER, INTER, INTER, SWITCH]
            if any(model.RefOrderHint(i) is None or (r.is_usual and isinstance(model.slots[i], Lost)) for i in range(8)):
                choices = [KEY]
            self.frame_type = f(2, "frame_type", choices)
            self.show_frame = f(1, "show_frame")
            if self.show_frame:
                self.presentation_time = model.temporal_point_info(r)
                self.showable = int(self.frame_type != KEY)
            else:
                self.showable = f(1, "showable_frame")
            if self.frame_type == SWITCH or self.refresh_all():
                self.resilient = 1
            else:
                self.resilient = f(1, "error_resilient_mode")
            model.may_be_key = self.frame_type == KEY
        self.intra = self.frame_type in (KEY, INTRA_ONLY)
        self.start()
        self.sizes()
        self.disable_end_update = 1
        if not (seq.reduced or self.disable_cdf_update):
            self.disable_end_update = f(1, "disable_frame_end_update_cdf")
        self.previous = None
        if self.primary != NONE:
            self.previous = model.frame(self.ref_frame_idx[self.primary])
        self.tile_info()
        self.quantization_params()
        self.segmentation_params()
        self.deltas()
        self.lossless()
        self.loop_filter_params()
        self.cdef_params()
        self.lr_params()
        self.tx_mode = "Smallest"
        if not self.CodedLossless:
            self.tx_mode = "Any" if f(1, "tx_mode") else "Largest"
        self.reference_select = 0 if self.intra else f(1, "reference_select")
        self.skip_mode_params()
        self.warped = 0
        if not self.intra and not self.resilient and seq.warped:
            self.warped = f(1, "allow_warped_motion")
        self.reduced_tx_set = f(1, "reduced_tx_set")
        self.global_motion_params()
        self.film_grain_params()

    def start(self):
        f, seq, model = self.r.f, self.seq, self.model
        self.disable_cdf_update = f(1, "disable_cdf_update")
        self.tools = f(1, "allow_screen_content_tools") if seq.force_tools == 2 else seq.force_tools
        self.integer_mv = 0
        if self.tools:
            self.integer_mv = f(1, "force_integer_mv") if seq.force_integer == 2 else seq.force_integer
        if self.intra:
            self.integer_mv = 1
        self.id = f(seq.idLen, "current_frame_id", self.near_ids()) if seq.idLen else None
        if self.frame_type == SWITCH:
            self.size_override = 1
        else:
            self.size_override = 0 if seq.reduced else f(1, "frame_size_override_flag")
        self.OrderHint = f(seq.OrderHintBits, "order_hint")
        self.primary = NONE if self.intra or self.resilient else f(3, "primary_ref_frame")
        if seq.model and f(1, "buffer_removal_time_present_flag"):
            for number, point in enumerate(seq.points):
                if point["model"] and in_layers(point["idc"], self.layer or (0, 0)):
                    f(seq.model["removal"], f"buffer_removal_time[{number}]")
        if self.frame_type == SWITCH or self.refresh_all():
            self.refresh = 0xFF
        else:
            choices = range(255) if self.frame_type == INTRA_ONLY else None
            model.refresh = self.refresh = f(8, "refresh_frame_flags", choices)
        if self.frame_type == INTRA_ONLY and self.refresh == 0xFF:
            raise Bad("refresh_frame_flags")
        if (not self.intra or self.refresh != 0xFF) and self.resilient and seq.enable_order_hint:
            for i in range(8):
                known = model.RefOrderHint(i)
                hint = f(seq.OrderHintBits, f"ref_order_hint[{i}]", None if known is None else [known])
                if hint != known:
                    slot = model.slots[i]
                    model.slots[i] = Lost(hint, slot.may_be_key if isinstance(slot, Lost) else True)

    def near_ids(self):
        """The numbers with which `mark_ref_frames` keeps all references, as ffmpeg goes by it. We don't."""
        ids = {slot.id for slot in self.model.slots if isinstance(slot, Frame)}
        if not ids or self.refresh_all():
            return None
        most = (1 << self.seq.idLen) - 1
        return [i for i in (max(ids), min(max(ids) + 1, most)) if i - min(ids) <= 1 << self.seq.diffLen] or [max(ids)]

    def refresh_all(self):
        return self.frame_type == KEY and self.show_frame

    def sizes(self):
        f, seq, model = self.r.f, self.seq, self.model
        self.intrabc = 0
        self.ref_frame_idx = None
        self.high_precision = self.filter = self.motion_mode = self.use_ref_frame_mvs = 0
        if self.intra:
            self.frame_size()
            self.render_size()
            if self.tools and self.UpscaledWidth == self.FrameWidth:
                self.intrabc = f(1, "allow_intrabc")
            return
        short = seq.enable_order_hint and f(1, "frame_refs_short_signaling")
        if short:
            hints = [model.RefOrderHint(i) for i in range(8)]
            earlier = [i for i in range(8) if hints[i] is not None and self.distance(hints[i], self.OrderHint) < 0]
            last = f(3, "last_frame_idx", earlier or None)
            gold = f(3, "gold_frame_idx", earlier or None)
            if None in hints:
                raise Bad("reference")
            self.ref_frame_idx = self.set_frame_refs(hints, last, gold)
        else:
            self.ref_frame_idx = []
        for i in range(7):
            if not short:
                self.ref_frame_idx.append(f(3, f"ref_frame_idx[{i}]"))
            if seq.idLen:
                f(seq.diffLen, f"delta_frame_id_minus_1[{i}]")
            if model.RefOrderHint(self.ref_frame_idx[i]) is None:
                raise Bad("reference")
        if self.size_override and not self.resilient:
            self.frame_size_with_refs()
        else:
            self.frame_size()
            self.render_size()
        for i in self.ref_frame_idx:
            ref = model.slots[i]
            if isinstance(ref, Frame) and not (
                2 * self.FrameWidth >= ref.UpscaledWidth
                and 2 * self.FrameHeight >= ref.FrameHeight
                and self.FrameWidth <= 16 * ref.UpscaledWidth
                and self.FrameHeight <= 16 * ref.FrameHeight
            ):
                raise Bad("size of a reference")
        self.high_precision = 0 if self.integer_mv else f(1, "allow_high_precision_mv")
        self.filter = 4 if f(1, "is_filter_switchable") else f(2, "interpolation_filter")
        self.motion_mode = f(1, "is_motion_mode_switchable")
        if not self.resilient and seq.ref_frame_mvs:
            self.use_ref_frame_mvs = f(1, "use_ref_frame_mvs")

    def distance(self, a, b):
        """`get_relative_dist`"""
        if not self.seq.enable_order_hint:
            return 0
        diff = a - b
        m = 1 << (self.seq.OrderHintBits - 1)
        return (diff & (m - 1)) - (diff & m)

    def set_frame_refs(self, hints, last, gold):
        idx = [-1] * 7
        idx[0], idx[3] = last, gold
        used = [i in (last, gold) for i in range(8)]
        cur = 1 << (self.seq.OrderHintBits - 1)
        shifted = [cur + self.distance(hint, self.OrderHint) for hint in hints]
        if shifted[last] >= cur or shifted[gold] >= cur:
            raise Bad("last_frame_idx")

        def find_latest_backward():
            ref = -1
            for i in range(8):
                hint = shifted[i]
                if not used[i] and hint >= cur and (ref < 0 or hint >= latest):
                    ref, latest = i, hint
            return ref

        def find_earliest_backward():
            ref = -1
            for i in range(8):
                hint = shifted[i]
                if not used[i] and hint >= cur and (ref < 0 or hint < earliest):
                    ref, earliest = i, hint
            return ref

        def find_latest_forward():
            ref = -1
            for i in range(8):
                hint = shifted[i]
                if not used[i] and hint < cur and (ref < 0 or hint >= latest):
                    ref, latest = i, hint
            return ref

        for at, find in ((6, find_latest_backward), (4, find_earliest_backward), (5, find_earliest_backward)):
            ref = find()
            if ref >= 0:
                idx[at], used[ref] = ref, True
        for at in (1, 2, 4, 5, 6):
            if idx[at] < 0:
                ref = find_latest_forward()
                if ref >= 0:
                    idx[at], used[ref] = ref, True
        ref = -1
        for i in range(8):
            if ref < 0 or shifted[i] < earliest:
                ref, earliest = i, shifted[i]
        return [ref if i < 0 else i for i in idx]

    def frame_size(self):
        f, seq = self.r.f, self.seq
        self.FrameWidth, self.FrameHeight = seq.width, seq.height
        if self.size_override:
            # SVT-AV1 names a height above the largest one when it uses superres, so that has to be read, too.
            half = lambda size: range((size - 1) // 2, size)
            self.FrameWidth = f(seq.width_bits, "frame_width_minus_1", half(seq.width)) + 1
            self.FrameHeight = f(seq.height_bits, "frame_height_minus_1", half(seq.height)) + 1
        self.superres_params()

    def render_size(self):
        self.RenderWidth, self.RenderHeight = self.UpscaledWidth, self.FrameHeight
        if self.r.f(1, "render_and_frame_size_different"):
            self.RenderWidth = self.r.f(16, "render_width_minus_1") + 1
            self.RenderHeight = self.r.f(16, "render_height_minus_1") + 1

    def frame_size_with_refs(self):
        for i in range(7):
            if self.r.f(1, f"found_ref[{i}]"):
                ref = self.model.frame(self.ref_frame_idx[i])
                self.FrameWidth, self.FrameHeight = ref.UpscaledWidth, ref.FrameHeight
                self.RenderWidth, self.RenderHeight = ref.RenderWidth, ref.RenderHeight
                self.superres_params()
                return
        self.frame_size()
        self.render_size()

    def superres_params(self):
        self.SuperresDenom = 8
        if self.seq.enable_superres and self.r.f(1, "use_superres"):
            self.SuperresDenom = self.r.f(3, "coded_denom") + 9
        self.UpscaledWidth = self.FrameWidth
        self.FrameWidth = (self.UpscaledWidth * 8 + self.SuperresDenom // 2) // self.SuperresDenom
        self.MiCols = 2 * ((self.FrameWidth + 7) >> 3)
        self.MiRows = 2 * ((self.FrameHeight + 7) >> 3)

    def tile_info(self):
        r, large = self.r, self.seq.use_128x128
        sbCols = (self.MiCols + 31) >> 5 if large else (self.MiCols + 15) >> 4
        sbRows = (self.MiRows + 31) >> 5 if large else (self.MiRows + 15) >> 4
        sbShift = 5 if large else 4
        sbSize = sbShift + 2
        maxTileWidthSb = 4096 >> sbSize
        maxTileAreaSb = (4096 * 2304) >> (2 * sbSize)
        minLog2TileCols = tile_log2(maxTileWidthSb, sbCols)
        maxLog2TileCols = tile_log2(1, min(sbCols, 64))
        maxLog2TileRows = tile_log2(1, min(sbRows, 64))
        minLog2Tiles = max(minLog2TileCols, tile_log2(maxTileAreaSb, sbRows * sbCols))
        if r.f(1, "uniform_tile_spacing_flag"):
            colsLog2 = r.increments(minLog2TileCols, maxLog2TileCols, "tile_cols_log2")
            step = (sbCols + (1 << colsLog2) - 1) >> colsLog2
            self.cols = [start << sbShift for start in range(0, sbCols, step)] + [self.MiCols]
            minLog2TileRows = max(minLog2Tiles - colsLog2, 0)
            rowsLog2 = r.increments(minLog2TileRows, maxLog2TileRows, "tile_rows_log2")
            step = (sbRows + (1 << rowsLog2) - 1) >> rowsLog2
            self.rows = [start << sbShift for start in range(0, sbRows, step)] + [self.MiRows]
        else:
            self.cols, widest, start = [], 0, 0
            while start < sbCols:
                self.cols.append(start << sbShift)
                if len(self.cols) > 64:
                    raise Bad("too many columns")
                size = r.ns(min(sbCols - start, maxTileWidthSb), f"width_in_sbs_minus_1[{len(self.cols) - 1}]") + 1
                widest = max(size, widest)
                start += size
            self.cols.append(self.MiCols)
            colsLog2 = tile_log2(1, len(self.cols) - 1)
            area = sbRows * sbCols
            if minLog2Tiles > 0:
                area >>= minLog2Tiles + 1
            maxTileHeightSb = max(area // widest, 1)
            self.rows, start = [], 0
            while start < sbRows:
                self.rows.append(start << sbShift)
                if len(self.rows) > 64:
                    raise Bad("too many rows")
                size = r.ns(min(sbRows - start, maxTileHeightSb), f"height_in_sbs_minus_1[{len(self.rows) - 1}]") + 1
                if r.is_usual and size > 256:
                    raise Bad("ffmpeg keeps this number in 8 bits")
                start += size
            self.rows.append(self.MiRows)
            rowsLog2 = tile_log2(1, len(self.rows) - 1)
        self.count = (len(self.cols) - 1) * (len(self.rows) - 1)
        self.log2 = colsLog2 + rowsLog2
        self.context = self.size_bytes = 0
        if self.log2 > 0:
            self.context = r.f(self.log2, "context_update_tile_id", range(self.count))
            if self.context >= self.count:
                raise Bad("context_update_tile_id")
            self.size_bytes = r.f(2, "tile_size_bytes_minus_1") + 1

    def read_delta_q(self, name):
        return self.r.su(7, f"{name}.delta_q") if self.r.f(1, f"{name}.delta_coded") else 0

    def quantization_params(self):
        f, seq = self.r.f, self.seq
        self.base_q_idx = f(8, "base_q_idx", None if f.__self__.source.at % 4 else [0, 0, 1, 20])
        self.DeltaQYDc = self.read_delta_q("delta_q_y_dc")
        self.DeltaQUDc = self.DeltaQUAc = self.DeltaQVDc = self.DeltaQVAc = 0
        if not seq.mono:
            diff = seq.separate_uv and f(1, "diff_uv_delta")
            self.DeltaQVDc = self.DeltaQUDc = self.read_delta_q("delta_q_u_dc")
            self.DeltaQVAc = self.DeltaQUAc = self.read_delta_q("delta_q_u_ac")
            if diff:
                self.DeltaQVDc = self.read_delta_q("delta_q_v_dc")
                self.DeltaQVAc = self.read_delta_q("delta_q_v_ac")
        self.qm = None
        if f(1, "using_qmatrix"):
            y, u = f(4, "qm_y"), f(4, "qm_u")
            self.qm = [y, u, f(4, "qm_v") if seq.separate_uv else u]

    def segmentation_params(self):
        r, f = self.r, self.r.f
        self.segmentation = f(1, "segmentation_enabled")
        self.features = [[None] * 8 for _ in range(8)]
        if not self.segmentation:
            return
        self.update_map, self.temporal, self.update_data = 1, 0, 1
        if self.previous:
            self.update_map = f(1, "segmentation_update_map")
            if self.update_map:
                self.temporal = f(1, "segmentation_temporal_update")
            self.update_data = f(1, "segmentation_update_data")
            self.features = self.previous.features
        if self.update_data:
            self.features = [[None] * 8 for _ in range(8)]
            for i in range(8):
                for j, (bits, limit) in enumerate([(8, 255), (6, 63), (6, 63), (6, 63), (6, 63), (3, 7), (0, 0), (0, 0)]):
                    if f(1, f"feature_enabled[{i}][{j}]"):
                        name = f"feature_value[{i}][{j}]"
                        value = r.su(1 + bits, name) if j < 5 else f(bits, name)
                        self.features[i][j] = max(-limit, min(limit, value))

    def deltas(self):
        f = self.r.f
        self.delta_q_res = self.delta_lf = None
        lossless = all(self.qindex(i) == 0 for i in range(8)) and not self.changes()
        if self.base_q_idx > 0 and f(1, "delta_q_present", [0] if lossless else None):
            self.delta_q_res = f(2, "delta_q_res")
            if not self.intrabc and f(1, "delta_lf_present"):
                self.delta_lf = (f(2, "delta_lf_res"), f(1, "delta_lf_multi"))

    def qindex(self, segment):
        return max(0, min(255, self.base_q_idx + (self.features[segment][0] or 0)))

    def changes(self):
        return any([self.DeltaQYDc, self.DeltaQUDc, self.DeltaQUAc, self.DeltaQVDc, self.DeltaQVAc])

    def lossless(self):
        self.LosslessArray = [self.qindex(i) == 0 and not self.changes() for i in range(8)]
        self.CodedLossless = all(self.LosslessArray)
        if self.CodedLossless and self.delta_q_res is not None:
            raise Bad("delta_q_present")
        self.AllLossless = self.CodedLossless and self.FrameWidth == self.UpscaledWidth

    def loop_filter_params(self):
        r, f = self.r, self.r.f
        self.levels, self.sharpness, self.delta_enabled = [0] * 4, 0, 0
        self.ref_deltas, self.mode_deltas = [1, 0, 0, 0, -1, 0, -1, -1], [0, 0]
        if self.CodedLossless or self.intrabc:
            return
        if self.previous:
            self.ref_deltas = list(self.previous.ref_deltas)
            self.mode_deltas = list(self.previous.mode_deltas)
        self.levels[0] = f(6, "loop_filter_level[0]")
        self.levels[1] = f(6, "loop_filter_level[1]")
        if not self.seq.mono and (self.levels[0] or self.levels[1]):
            self.levels[2] = f(6, "loop_filter_level[2]")
            self.levels[3] = f(6, "loop_filter_level[3]")
        self.sharpness = f(3, "loop_filter_sharpness")
        self.delta_enabled = f(1, "loop_filter_delta_enabled")
        if self.delta_enabled and f(1, "loop_filter_delta_update"):
            for i in range(8):
                if f(1, f"update_ref_delta[{i}]"):
                    self.ref_deltas[i] = r.su(7, f"loop_filter_ref_deltas[{i}]")
            for i in range(2):
                if f(1, f"update_mode_delta[{i}]"):
                    self.mode_deltas[i] = r.su(7, f"loop_filter_mode_deltas[{i}]")

    def cdef_params(self):
        f = self.r.f
        self.cdef = None
        if self.CodedLossless or self.intrabc or not self.seq.enable_cdef:
            return
        self.cdef = Struct("Cdef", damping=f(2, "cdef_damping_minus_3") + 3, luma=[], chroma=[])
        planes = [("y", "luma")] + ([] if self.seq.mono else [("uv", "chroma")])
        for i in range(1 << f(2, "cdef_bits")):
            for plane, field in planes:
                primary = f(4, f"cdef_{plane}_pri_strength[{i}]")
                secondary = f(2, f"cdef_{plane}_sec_strength[{i}]")
                secondary += secondary == 3
                self.cdef.fields[field].append(Struct("Strength", primary=primary, secondary=secondary))

    def lr_params(self):
        f, seq = self.r.f, self.seq
        self.lr = None
        if self.AllLossless or self.intrabc or not seq.enable_restoration:
            return
        types = [f(2, f"lr_type[{i}]") for i in range(1 if seq.mono else 3)]
        if not any(types):
            return
        if seq.use_128x128:
            shift = f(1, "lr_unit_shift") + 1
        else:
            # ffmpeg makes one element of this and of `lr_unit_extra_shift`.
            shift = self.r.increments(0, 2, "lr_unit_shift")
        uv_shift = f(1, "lr_uv_shift") if seq.ssx and seq.ssy and any(types[1:]) else 0
        names = [None, Some("Any"), Some("Wiener"), Some("SelfGuided")]
        planes = [names[kind] for kind in types] + [None] * (3 - len(types))
        size = 256 >> (2 - shift)
        self.lr = Struct("Restoration", planes=planes, unit_size=size, color_unit_size=size >> uv_shift)

    def skip_mode_params(self):
        self.skip_mode = None
        if self.intra or not self.reference_select or not self.seq.enable_order_hint:
            return
        forward = backward = second = -1
        hints = [self.model.RefOrderHint(i) for i in self.ref_frame_idx]
        for i, hint in enumerate(hints):
            if self.distance(hint, self.OrderHint) < 0:
                if forward < 0 or self.distance(hint, forwardHint) > 0:
                    forward, forwardHint = i, hint
            elif self.distance(hint, self.OrderHint) > 0:
                if backward < 0 or self.distance(hint, backwardHint) < 0:
                    backward, backwardHint = i, hint
        if forward < 0:
            return
        if backward < 0:
            for i, hint in enumerate(hints):
                if self.distance(hint, forwardHint) < 0:
                    if second < 0 or self.distance(hint, secondHint) > 0:
                        second, secondHint = i, hint
            if second < 0:
                return
            backward = second
        if self.r.f(1, "skip_mode_present"):
            self.skip_mode = [min(forward, backward), max(forward, backward)]

    def global_motion_params(self):
        f = self.r.f
        self.gm = [(IDENTITY, [0, 0, 1 << 16, 0, 0, 1 << 16]) for _ in range(7)]
        if self.intra:
            return
        for ref in range(7):
            kind = IDENTITY
            if f(1, f"is_global[{ref + 1}]"):
                if f(1, f"is_rot_zoom[{ref + 1}]"):
                    kind = ROTZOOM
                else:
                    kind = TRANSLATION if f(1, f"is_translation[{ref + 1}]") else AFFINE
            params = [0, 0, 1 << 16, 0, 0, 1 << 16]
            read = lambda idx: self.read_global_param(kind, ref, idx)
            if kind >= ROTZOOM:
                params[2], params[3] = read(2), read(3)
                if kind == AFFINE:
                    params[4], params[5] = read(4), read(5)
                else:
                    params[4], params[5] = -params[3], params[2]
            if kind >= TRANSLATION:
                params[0], params[1] = read(0), read(1)
            self.gm[ref] = (kind, params)

    def read_global_param(self, kind, ref, idx):
        absBits, precBits = 12, 15
        if idx < 2:
            absBits, precBits = 12, 6
            if kind == TRANSLATION:
                absBits, precBits = 9 - (not self.high_precision), 3 - (not self.high_precision)
        precDiff = 16 - precBits
        rnd = 1 << 16 if idx % 3 == 2 else 0
        sub = 1 << precBits if idx % 3 == 2 else 0
        mx = 1 << absBits
        previous = self.previous.gm[ref][1][idx] if self.previous else rnd
        r = (previous >> precDiff) - sub
        low, high = -mx, mx + 1
        x = self.unsigned_subexp_with_ref(high - low, r - low, f"[{ref + 1}][{idx}]") + low
        return (x << precDiff) + rnd

    def unsigned_subexp_with_ref(self, mx, r, at):
        def inverse_recenter(r, v):
            if v > 2 * r:
                return v
            return r - ((v + 1) >> 1) if v & 1 else r + (v >> 1)

        if not 0 <= r < mx:
            raise Bad("gm_params")
        v = self.subexp(mx, at)
        if (r << 1) <= mx:
            return inverse_recenter(r, v)
        return mx - 1 - inverse_recenter(mx - 1 - r, v)

    def subexp(self, numSyms, at):
        i, mk, k = 0, 0, 3
        first = len(self.r.log)
        while True:
            b2 = k + i - 1 if i else k
            a = 1 << b2
            if numSyms <= mk + 3 * a:
                self.r.join(first, f"subexp_more_bits{at}", i)
                return self.r.ns(numSyms - mk, f"subexp_final_bits{at}") + mk
            if not self.r.f(1, f"subexp_more_bits{at}"):
                self.r.join(first, f"subexp_more_bits{at}", i)
                return self.r.f(b2, f"subexp_bits{at}") + mk
            i += 1
            mk += a

    def points(self, name, most):
        f = self.r.f
        count = f(4, f"num_{name}_points", range(most + 1))
        if count > most:
            raise Bad(f"num_{name}_points")
        points, last = [], -1
        for i in range(count):
            value = f(8, f"point_{name}_value[{i}]", range(last + 1, 256 - count + i + 1))
            if value <= last:
                raise Bad(f"point_{name}_value")
            last = value
            points.append(Struct("GrainPoint", value=value, strength=f(8, f"point_{name}_scaling[{i}]")))
        return points

    def film_grain_params(self):
        f, seq = self.r.f, self.seq
        self.grain = None
        if not seq.film_grain or not (self.show_frame or self.showable):
            return
        if not f(1, "apply_grain"):
            return
        seed = f(16, "grain_seed")
        if self.frame_type == INTER and not f(1, "update_grain"):
            idx = f(3, "film_grain_params_ref_idx", self.ref_frame_idx)
            if idx not in self.ref_frame_idx:
                raise Bad("film_grain_params_ref_idx")
            grain = self.model.frame(idx).grain
            self.grain = grain and Struct("Grain", **{**grain.fields, "seed": seed})
            return
        y = self.points("y", 14)
        from_luma = 0 if seq.mono else f(1, "chroma_scaling_from_luma")
        cb, cr = [], []
        if not (seq.mono or from_luma or (seq.ssx and seq.ssy and not y)):
            cb, cr = self.points("cb", 10), self.points("cr", 10)
            if seq.ssx and seq.ssy and bool(cb) != bool(cr):
                raise Bad("num_cr_points")
        scaling = f(2, "grain_scaling_minus_8") + 8
        lag = f(2, "ar_coeff_lag")
        numPosLuma = 2 * lag * (lag + 1)
        coeffs = lambda name, count: [f(8, f"ar_coeffs_{name}_plus_128[{i}]") - 128 for i in range(count)]
        ar_y = coeffs("y", numPosLuma) if y else []
        numPosChroma = numPosLuma + bool(y)
        ar_cb = coeffs("cb", numPosChroma) if from_luma or cb else []
        ar_cr = coeffs("cr", numPosChroma) if from_luma or cr else []
        ar_shift = f(2, "ar_coeff_shift_minus_6") + 6
        scale_shift = f(2, "grain_scale_shift")

        def color(name, points, weights):
            mult = luma_mult = offset = 0
            if points:
                mult, luma_mult, offset = f(8, f"{name}_mult"), f(8, f"{name}_luma_mult"), f(9, f"{name}_offset")
            fields = dict(points=points, weights=weights, color_share=mult, luma_share=luma_mult, offset=offset)
            return Struct("ColorGrain", **fields)

        cb, cr = color("cb", cb, ar_cb), color("cr", cr, ar_cr)
        self.grain = Struct(
            "Grain",
            seed=seed,
            luma=y,
            cb=cb,
            cr=cr,
            is_from_luma=bool(from_luma),
            strength_shift=scaling,
            reach=lag,
            luma_weights=ar_y,
            weight_shift=ar_shift,
            random_shift=scale_shift,
            has_overlap=bool(f(1, "overlap_flag")),
            is_limited=bool(f(1, "clip_to_restricted_range")),
        )

    def inter_text(self):
        references = [
            Struct(
                "Reference",
                slot=idx,
                order_hint=hint,
                is_later=self.distance(hint, self.OrderHint) > 0,
            )
            for idx, hint in zip(self.ref_frame_idx, self.hints)
        ]
        kinds = ["Still", "Shift", "Zoom", "Affine"]
        return Struct(
            "Inter",
            references=references,
            is_precise=bool(self.high_precision),
            filter=[Some("Normal"), Some("Smooth"), Some("Sharp"), Some("Linear"), None][self.filter],
            has_motion_modes=bool(self.motion_mode),
            has_projected_motion=bool(self.use_ref_frame_mvs),
            has_pairs=bool(self.reference_select),
            skip_pair=option(self.skip_mode),
            has_warped_motion=bool(self.warped),
            motion=[Struct("Motion", kind=kinds[kind], params=params) for kind, params in self.gm],
        )

    def text(self):
        segmentation = None
        if self.segmentation:
            segments = [
                Struct(
                    "Segment",
                    quantizer=option(row[0]),
                    loop_filter=[option(value) for value in row[1:5]],
                    reference=option(row[5]),
                    is_skipped=row[6] is not None,
                    is_global=row[7] is not None,
                )
                for row in self.features
            ]
            segmentation = Struct(
                "Segmentation",
                updates_map=bool(self.update_map),
                is_temporal=bool(self.temporal),
                updates_segments=bool(self.update_data),
                segments=segments,
            )
        temporal, spatial = self.layer or (0, 0)
        size = Struct(
            "Size",
            width=self.UpscaledWidth,
            height=self.FrameHeight,
            coded_width=self.FrameWidth,
            render_width=self.RenderWidth,
            render_height=self.RenderHeight,
            superres_denominator=self.SuperresDenom,
        )
        quantizer = Struct(
            "Quantizer",
            base=self.base_q_idx,
            luma_dc=self.DeltaQYDc,
            u_dc=self.DeltaQUDc,
            u_ac=self.DeltaQUAc,
            v_dc=self.DeltaQVDc,
            v_ac=self.DeltaQVAc,
            matrices=option(self.qm),
        )
        loop_filter = Struct(
            "LoopFilter",
            levels=self.levels[:2],
            color_levels=self.levels[2:],
            sharpness=self.sharpness,
            has_changes=bool(self.delta_enabled),
            reference_changes=self.ref_deltas,
            mode_changes=self.mode_deltas,
        )
        delta_lf = self.delta_lf and Struct("FilterChange", shift=self.delta_lf[0], is_multi=bool(self.delta_lf[1]))
        frame = Struct(
            "Frame",
            sequence="..",
            layer=Struct("Layer", temporal=temporal, spatial=spatial),
            kind=["Key", "Inter", "IntraOnly", "Switch"][self.frame_type],
            is_shown=bool(self.show_frame),
            is_showable=bool(self.showable),
            presentation_time=option(self.presentation_time),
            is_error_resilient=bool(self.resilient),
            is_adaptive=not self.disable_cdf_update,
            keeps_probabilities=not self.disable_end_update,
            has_screen_content_tools=bool(self.tools),
            has_integer_motion=bool(self.integer_mv),
            id=option(self.id),
            order_hint=self.OrderHint,
            primary=None if self.primary == NONE else Some(self.primary),
            refreshes=self.refresh,
            has_size=bool(self.size_override),
            size=size,
            has_block_copy=bool(self.intrabc),
            inter=None if self.intra else Some(self.inter_text()),
            tiles=Struct("Tiles", columns=self.cols, rows=self.rows, context=self.context, size_len=self.size_bytes),
            quantizer=quantizer,
            segmentation=option(segmentation),
            quantizer_change=option(self.delta_q_res),
            filter_change=option(delta_lf),
            is_lossless=self.LosslessArray,
            loop_filter=loop_filter,
            cdef=option(self.cdef),
            restoration=option(self.lr),
            transforms=self.tx_mode,
            has_fewer_transforms=bool(self.reduced_tx_set),
            grain=option(self.grain),
        )
        return show(frame)


def in_layers(idc, layer):
    temporal, spatial = layer
    return idc == 0 or bool((idc >> temporal) & 1 and (idc >> (spatial + 8)) & 1)


class Lost:
    """A slot without a frame: its order hint, if a header said it, and whether a keyframe may have been lost there."""

    def __init__(self, hint, may_be_key):
        self.OrderHint, self.may_be_key = hint, may_be_key


class Model:
    """Everything that is kept from one unit to the next, and the lines that the example prints."""

    def __init__(self):
        self.sequence = None

        # Frames or lost ones. A keyframe that has been shown from its slot is no longer showable.
        self.slots = [Lost(None, False)] * 8
        self.open = None
        self.lines = []
        self.dropped = False

    def copy(self):
        other = Model()
        other.sequence, other.slots, other.open = self.sequence, list(self.slots), self.open
        other.lines, other.dropped = list(self.lines), self.dropped
        return other

    def RefOrderHint(self, i):
        return self.slots[i].OrderHint

    def frame(self, i):
        if not isinstance(self.slots[i], Frame):
            raise Bad("reference")
        return self.slots[i]

    def temporal_point_info(self, r):
        seq = self.sequence
        if seq.model and seq.timing[2] is None:
            return r.f(seq.model["presentation"], "frame_presentation_time")
        return None

    def unit(self, r, kind, layer):
        """Reads the body of a unit, as section 7.21 and our own rules for damaged frame headers say: the slots named by
        such a header are lost then, and order hints of lost frames are forgotten."""
        if kind == SEQUENCE:
            try:
                sequence = Sequence(r)
            except Bad:
                self.open, self.sequence, self.slots = None, None, [Lost(None, False)] * 8
                raise
            if self.sequence is None or self.sequence.text() != sequence.text():
                self.open, self.sequence, self.slots = None, sequence, [Lost(None, False)] * 8
                self.lines.append(sequence.text())
            return
        if kind == DELIMITER:
            self.open = None
            return
        if self.sequence and layer and not in_layers(self.sequence.points[0]["idc"], layer):
            self.dropped = True
            return
        if kind in (FRAME_HEADER, FRAME):
            self.open = None
            self.refresh, self.may_be_key = 0xFF, True
            try:
                if self.sequence is None:
                    raise Bad("no sequence")
                self.frame_header(r, kind, layer)
            except Bad as bad:
                lost = Lost(None, self.may_be_key)
                self.slots = [lost if self.refresh >> i & 1 else slot for i, slot in enumerate(self.slots)]
                if str(bad) != "reference":
                    self.slots = [
                        Lost(None, slot.may_be_key) if isinstance(slot, Lost) else slot for slot in self.slots
                    ]
                self.open = None
                raise
        elif kind == TILE_GROUP:
            if self.open is None or self.open[0].layer != layer:
                raise Bad("no frame")
            self.tile_group(r, True)
        elif kind == REDUNDANT and self.open is None:
            raise Bad("no frame")
        elif kind == TILE_LIST:
            raise Bad("tile list")

    def frame_header(self, r, kind, layer):
        shown = [i for i in range(8) if isinstance(self.slots[i], Frame) and self.slots[i].showable]
        choices = [0] if kind == FRAME or not shown else None
        if not r.is_usual:
            # Lost ones are shown as well.
            shown += range(8)
            choices = [0, 0, 0, 1]
        if not self.sequence.reduced and r.f(1, "show_existing_frame", choices):
            idx = r.f(3, "frame_to_show_map_idx", shown or None)
            time = self.temporal_point_info(r)
            if self.sequence.idLen:
                r.f(self.sequence.idLen, "display_frame_id")
            frame = self.slots[idx]
            if not (frame.may_be_key if isinstance(frame, Lost) else frame.frame_type == KEY):
                self.refresh = 0
            if kind == FRAME:
                raise Bad("show_existing_frame")
            r.trailing()
            if not self.frame(idx).showable:
                raise Bad("frame_to_show_map_idx")
            if frame.frame_type == KEY:
                again = object.__new__(Frame)
                again.__dict__.update(frame.__dict__, showable=0)
                self.slots = [again] * 8
            self.lines.append(show(Struct("Again", slot=idx, frame="..", presentation_time=option(time))))
            return
        frame = Frame(r, self, layer)
        if not frame.intra:
            frame.hints = [self.RefOrderHint(i) for i in frame.ref_frame_idx]
        self.open = [frame, 0]
        if kind == FRAME:
            r.align()
            self.tile_group(r, False)
        else:
            r.trailing()
        for i in range(8):
            if frame.refresh >> i & 1:
                self.slots[i] = frame
        self.lines.append(frame.text())

    def tile_group(self, r, is_alone):
        frame, following = self.open
        first, last = 0, frame.count - 1
        if frame.count > 1:
            parts = [0, 1] if is_alone and following == 0 else [int(is_alone)]
            if r.f(1, "tile_start_and_end_present_flag", parts):
                if not is_alone:
                    raise Bad("tile_start_and_end_present_flag")
                first = r.f(frame.log2, "tg_start", [following])
                last = r.f(frame.log2, "tg_end", range(following, frame.count))
                if not first <= last < frame.count:
                    raise Bad("tg_end")
        r.align()
        if first != following:
            raise Bad("tg_start")
        self.open = [frame, last + 1] if last + 1 < frame.count else None


def leb128(value):
    data = bytearray()
    while value >= 0x80:
        data.append(value & 0x7F | 0x80)
        value >>= 7
    return bytes(data + bytes([value]))


def pack(kind, layer, bits, tail=b""):
    """A unit of these bits and bytes."""
    bits += "0" * (-len(bits) % 8)
    body = bytes(int(bits[at : at + 8], 2) for at in range(0, len(bits), 8)) + tail
    head = kind << 3 | 2
    if layer is None:
        return bytes([head]) + leb128(len(body)) + body
    return bytes([head | 4, layer[0] << 5 | layer[1] << 3]) + leb128(len(body)) + body


def units(stream):
    """The units of a stream: the kind, the layer and the body, and where the body starts from the unit's first bit."""
    at = 0
    while at < len(stream):
        head, start = stream[at], at
        at += 1
        layer = None
        if head & 4:
            layer = (stream[at] >> 5, stream[at] >> 3 & 3)
            at += 1
        size = shift = 0
        while True:
            byte = stream[at]
            at += 1
            size |= (byte & 0x7F) << shift
            shift += 7
            if byte < 0x80:
                break
        yield head >> 3 & 15, layer, stream[at : at + size], at - start
        at += size


NAMES = {
    SEQUENCE: "Sequence",
    FRAME_HEADER: "FrameHeader",
    TILE_GROUP: "Tiles",
    FRAME: "Frame",
    REDUNDANT: "RepeatedHeader",
    TILE_LIST: "TileList",
}


def expect(stream):
    """What the example has to print, and the elements in each unit."""
    model, logs = Model(), []
    for kind, layer, body, head in units(stream):
        reader = Reader(Given(body))
        try:
            model.unit(reader, kind, layer)
        except Bad as bad:
            model.lines.append(f"{NAMES[kind]}: {bad}")
        logs.append((kind, [(at + 8 * head, name, bits, value) for at, name, bits, value in reader.log]))
    return model, logs


def make(rng, is_broken):
    """A random stream. If it `is_broken`, some of its headers break a rule."""
    model, stream = Model(), b""

    def add(kind, layer, tail=b"", tries=60):
        """Adds a unit that is allowed here, or one that isn't if none can be found or if that is wanted."""
        nonlocal model, stream
        broken = is_broken and rng.random() < 0.1
        for _ in range(tries):
            next_model, reader = model.copy(), Reader(Made(rng, not is_broken))
            try:
                next_model.unit(reader, kind, layer)
            except Bad:
                if not broken:
                    continue
                tail = rng.randbytes(20)
            model = next_model
            bits = reader.source.bits
            if is_broken and rng.random() < 0.03 and bits:
                # Something in it is wrong, so what the model says of it is not what has been read.
                at = rng.randrange(len(bits))
                bits = bits[:at] + "10"[int(bits[at])] + bits[at + 1 :]
                stream += pack(kind, layer, bits, tail)
                model, _ = expect(stream)
            else:
                stream += pack(kind, layer, bits, tail)
            return True
        return False

    def sequence():
        while not add(SEQUENCE, None):
            pass

    stream += pack(DELIMITER, None, "")
    sequence()
    for number in range(rng.randrange(5, 30)):
        if number:
            stream += pack(DELIMITER, None, "")
            model.open = None
        if rng.random() < 0.05:
            sequence()
        elif rng.random() < 0.1 and model.sequence:
            stream += last_sequence(stream)
            model, _ = expect(stream)
        if rng.random() < 0.1:
            stream += pack(PADDING, None, "", rng.randbytes(5) + b"\x80")
        layer = None
        if model.sequence and rng.random() < 0.5:
            idc = model.sequence.points[0]["idc"]
            layers = [(t, s) for t in range(8) for s in range(4) if in_layers(idc, (t, s)) or is_broken]
            layer = rng.choice(layers or [None])
        if rng.random() < 0.5:
            add(FRAME, layer, rng.randbytes(20))
        elif add(FRAME_HEADER, layer):
            repeated = stream
            while model.open:
                if rng.random() < 0.2:
                    header = list(units(repeated))[-1]
                    bits = "".join(f"{byte:08b}" for byte in header[2])
                    stream += pack(REDUNDANT, header[1], bits)
                if is_broken and rng.random() < 0.1:
                    # The text doesn't say that this ends the frame, but ffmpeg takes it so.
                    stream += last_sequence(stream)
                    model, _ = expect(stream)
                if not add(TILE_GROUP, layer, rng.randbytes(20)) or (is_broken and rng.random() < 0.1):
                    break
        if is_broken and rng.random() < 0.1:
            kind = rng.choice([TILE_GROUP, REDUNDANT, TILE_LIST, 9])
            stream += pack(kind, layer, "", rng.randbytes(10))
            model, _ = expect(stream)
    return stream


def last_sequence(stream):
    found = b""
    for kind, layer, body, _ in units(stream):
        if kind == SEQUENCE:
            found = pack(kind, layer, "", body)
    return found


def ivf(stream):
    """The stream as an IVF file, which ffmpeg reads as it is. It writes the headers of an `.obu` file anew first."""
    parts, at = [], 0
    for kind, _, body, head in units(stream):
        if kind == DELIMITER:
            parts.append(b"")
        parts[-1] += stream[at : at + head + len(body)]
        at += head + len(body)
    file = struct.pack("<4sHH4sHHIIII", b"DKIF", 0, 32, b"AV01", 64, 64, 25, 1, len(parts), 0)
    return file + b"".join(struct.pack("<IQ", len(part), number) + part for number, part in enumerate(parts))


def trace(stream):
    """The elements in each unit, as ffmpeg says."""
    command = ["ffmpeg", "-hide_banner", "-nostdin", "-nostats", "-f", "ivf", "-i", "-"]
    command += ["-c", "copy", "-copyinkf", "-bsf:v", "trace_headers", "-f", "null", "-"]
    text = subprocess.run(command, input=ivf(stream), capture_output=True).stderr.decode(errors="replace")
    logs, is_packet = [], False
    for line in re.findall(r"^\[trace_headers @ \w+\] (.*)$", text, re.M):
        if line.startswith(("Packet", "Extradata")):
            is_packet = line.startswith("Packet")
        elif line == "OBU header" and is_packet:
            logs.append([])
        elif is_packet and (element := re.match(r"(\d+) +(\S+) +([01]*) = (-?\d+)$", line)):
            at, name, bits, value = element.groups()
            logs[-1].append((int(at), name, bits, int(value)))
    return logs, text


def compare_trace(logs, stream):
    """The first difference between what the model has read and what ffmpeg has, if any."""
    theirs, text = trace(stream)
    kinds = [kind for kind, _ in logs if kind != DELIMITER]
    ours = [log for kind, log in logs if kind != DELIMITER]
    theirs = [log for log in theirs if not (len(log) > 1 and log[1][3] == DELIMITER)]
    said = re.findall(r"^\[trace_headers @ \w+\] (.*(?:out of range|nvalid|ailed).*)$", text, re.M)[:2]
    for number, (kind, our, their) in enumerate(zip(kinds, ours, theirs)):
        if kind not in (SEQUENCE, FRAME_HEADER, FRAME, TILE_GROUP):
            continue
        their = [element for element in their if not element[1].startswith("obu_") and element[2]]
        their = [element for element in their if element[1] not in ("temporal_id", "spatial_id", "extension_header_reserved_3bits")]
        for a, b in zip(our + [None] * 999, their):
            if a is None or (a[0], a[2]) != (b[0], b[2]):
                return f"unit {number}: {a} but {b} in ffmpeg, {said}"
        if len(our) > len(their):
            return f"unit {number}: {our[len(their)]} but nothing in ffmpeg, {said}"
    return None if len(ours) == len(theirs) else f"{len(ours)} units, but {len(theirs)} in ffmpeg, {said}"


def check(job):
    """Checks a stream, and says what is wrong with it."""
    program, path, has_trace = job
    stream = path.read_bytes()
    model, logs = expect(stream)
    run = subprocess.run([program, path], capture_output=True, text=True)
    if run.returncode:
        return path, f"exit code {run.returncode}: {run.stderr[-300:]}", 0, 0, False
    ours = [re.sub(rf"^({'|'.join(NAMES.values())}): .*", r"\1: error", line) for line in run.stdout.splitlines()]
    theirs = [re.sub(rf"^({'|'.join(NAMES.values())}): .*", r"\1: error", line) for line in model.lines]
    errors = sum(line.endswith(": error") for line in theirs)
    wrong = None
    for number, (a, b) in enumerate(zip(ours + [""] * 9999, theirs)):
        if a != b:
            at = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
            wrong = f"line {number + 1}: {a[max(at - 60, 0):at + 60]!r}, not {b[max(at - 60, 0):at + 60]!r} ({model.lines[number][:60]})"
            break
    if wrong is None and len(ours) != len(theirs):
        wrong = f"{len(ours)} lines, not {len(theirs)}"
    has_trace = has_trace and not model.dropped and not errors
    if wrong is None and has_trace:
        wrong = compare_trace(logs, stream)
    return path, wrong, len(theirs), errors, has_trace


def prepare(job):
    kind, folder, what = job
    if kind == "file":
        path = folder / f"{what[0]}-{pathlib.Path(what[1]).stem}.obu"
        if what[1].endswith(".obu"):
            path.write_bytes(pathlib.Path(what[1]).read_bytes())
            return path, True
        command = ["ffmpeg", "-v", "error", "-nostdin", "-i", what[1], "-map", "0:v:0", "-c", "copy", "-f", "obu", path]
        subprocess.run(command, check=True)
        return path, True
    path = folder / f"random-{what}.obu"
    path.write_bytes(of_seed(what))
    return path, what % 2 == 0


def of_seed(seed):
    return make(random.Random(seed), seed % 2 == 1)


def make_clip(path, *seeds):
    """Writes a file for the crate's tests."""
    stream = b"".join(of_seed(int(seed)) for seed in seeds)
    pathlib.Path(path).write_bytes(stream)
    model, _ = expect(stream)
    lines = [re.sub(r"^(\w+): .*", r"\1: error", line) for line in model.lines]
    text = "".join(line + "\n" for line in lines)
    errors = sum(line.endswith(": error") for line in lines)
    print(f"{len(stream)} bytes, {len(lines)} headers, {errors} of them errors, checksum {zlib.crc32(text.encode()):#010x}")


def whole(job):
    program, *rest = job
    path, has_trace = prepare(rest)
    result = check((program, path, has_trace))
    if result[1] is None:
        path.unlink()
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("program", type=pathlib.Path, nargs="?")
    parser.add_argument("folder", type=pathlib.Path, nargs="?")
    parser.add_argument("files", nargs="*")
    parser.add_argument("--random", type=int, default=0)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--clip", nargs="+", metavar=("FILE", "SEED"))
    options = parser.parse_args()
    if options.clip:
        make_clip(*options.clip)
        return
    if options.folder is None:
        parser.error("the program and a new folder are needed")
    options.folder.mkdir()
    jobs = [("file", options.folder, (number, file)) for number, file in enumerate(options.files)]
    jobs += [("random", options.folder, options.seed + number) for number in range(options.random)]
    jobs = [(options.program.resolve(), *job) for job in jobs]
    wrong = lines = errors = traced = 0
    with concurrent.futures.ProcessPoolExecutor() as pool:
        for path, difference, count, bad, has_trace in pool.map(whole, jobs, chunksize=4):
            lines += count
            errors += bad
            traced += has_trace
            if difference:
                wrong += 1
                if wrong <= 20:
                    print(f"{path}: {difference}")
    print(f"{len(jobs) - wrong} of {len(jobs)} streams are right, with {lines} headers, {errors} of them errors")
    print(f"ffmpeg has been asked about {traced} of the streams")
    sys.exit(wrong > 0)


if __name__ == "__main__":
    main()
