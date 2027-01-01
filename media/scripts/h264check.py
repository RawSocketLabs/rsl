#!/usr/bin/env python3
"""Check media-h264 against ffmpeg on what the headers of streams say.

h264check.py <FILE...>

The files are raw H.264 streams, such as the conformance streams of ITU-T H.264.1. ffmpeg's `trace_headers` prints each
number of the parameter sets and slice headers, and this works out from those what the crate has to say.

Slices that the crate refuses, as it should, are counted apart. Where pictures start is also compared with the first
macroblock of each slice, which must be the first of the picture. Only streams whose slices are in no order may differ.

ffmpeg doesn't open some streams, such as those whose planes are stored one after the other. They are only named.
"""

from collections import Counter, defaultdict
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
READER = ROOT / "target/release/examples/headers"

LAYOUTS = ["Gray", "Yuv420", "Yuv422", "Yuv444"]
STEPS = {"Gray": (1, 1), "Yuv420": (2, 2), "Yuv422": (2, 1), "Yuv444": (1, 1)}
SITINGS = ["Left", "Center", "TopLeft", "Top", "BottomLeft", "Bottom"]
ASPECTS = [None, (1, 1), (12, 11), (10, 11), (16, 11), (40, 33), (24, 11), (20, 11), (32, 11), (80, 33), (18, 11)]
ASPECTS += [(15, 11), (64, 33), (160, 99), (4, 3), (3, 2), (2, 1)]
EDGES = ["All", "None", "Inside"]

UNOPENED = "ffmpeg doesn't open it"

# The lists of tables 7-3 and 7-4, by whether they are for macroblocks with references.
FOUR = [
    [6, 13, 13, 20, 20, 20, 28, 28, 28, 28, 32, 32, 32, 37, 37, 42],
    [10, 14, 14, 20, 20, 20, 24, 24, 24, 24, 27, 27, 27, 30, 30, 34],
]
EIGHT = [
    [6, 10, 10, *[13, 11, 13], *[16] * 4, *[18] * 5, *[23] * 6, *[25] * 7, *[27] * 8, *[29] * 7, *[31] * 6]
    + [*[33] * 5, *[36] * 4, *[38] * 3, 40, 40, 42],
    [9, 13, 13, *[15, 13, 15], *[17] * 4, *[19] * 5, *[21] * 6, *[22] * 7, *[24] * 8, *[25] * 7, *[27] * 6]
    + [*[28] * 5, *[30] * 4, *[32] * 3, 33, 33, 35],
]
DEFAULTS = [FOUR[0]] * 3 + [FOUR[1]] * 3 + EIGHT * 3
FLAT = [[16] * 16] * 6 + [[16] * 64] * 6


class Unit(dict):
    """The numbers of a unit by their names. Those that come more than once are in `all`. Missing ones are 0."""

    def __init__(self):
        super().__init__()
        self.all = defaultdict(list)

    def __missing__(self, name):
        return 0

    def add(self, name, value):
        self.setdefault(name, value)
        self.all[name].append(value)


def units(path):
    """What ffmpeg finds in the units of a stream: the title of each and its numbers."""
    command = ["ffmpeg", "-hide_banner", "-nostdin", "-loglevel", "info", "-f", "h264", "-i", path]
    command += ["-c", "copy", "-bsf:v", "trace_headers", "-f", "null", "-"]
    process = subprocess.Popen(command, stderr=subprocess.PIPE, text=True, errors="replace")
    number = re.compile(r"\[trace_headers @ \w+\] \d+ +(\S+) +[01]* = (-?\d+)$")
    text = re.compile(r"\[trace_headers @ \w+\] (.*)$")
    title, unit, is_extra = None, Unit(), False
    for line in process.stderr:
        if found := number.match(line):
            unit.add(found[1], int(found[2]))
        elif found := text.match(line):
            if title and not is_extra:
                yield title, unit
            title, unit = None, Unit()
            if found[1] == "Extradata":
                is_extra = True
            elif found[1].startswith("Packet:"):
                is_extra = False
            elif not found[1].startswith("nal_unit_type:"):
                title = found[1]
    if title and not is_extra:
        yield title, unit
    process.wait()


def scaling(unit, prefix, count, before):
    """The lists of a parameter set. `before` are those to take if the first of a kind is not there."""
    lists = list(before)
    # ffmpeg counts the changes from 0 in each list, so all with the same number are together.
    seen = Counter()
    for index in range(count):
        size = 16 if index < 6 else 64
        step = 1 if index < 6 else 2
        if not unit[f"{prefix}_scaling_list_present_flag[{index}]"]:
            if index not in (0, 3, 6, 7):
                lists[index] = lists[index - step]
            continue
        made, last = [], 8
        for at in range(size):
            changes = unit.all[f"delta_scale[{at}]"]
            scale = (last + changes[seen[at]]) % 256
            seen[at] += 1
            if scale == 0:
                made = made + [last] * (size - len(made)) if made else DEFAULTS[index]
                break
            made.append(scale)
            last = scale
        lists[index] = made
    return lists


def names(lists):
    return {"four": lists[:6], "eight": lists[6:]}


def eights(layout):
    return 6 if layout == "Yuv444" else 2


def usability(unit):
    if not unit["vui_parameters_present_flag"]:
        return None
    aspect = None
    if unit["aspect_ratio_info_present_flag"]:
        aspect = (unit["sar_width"], unit["sar_height"])
        if unit["aspect_ratio_idc"] != 255:
            aspect = dict(enumerate(ASPECTS)).get(unit["aspect_ratio_idc"])
        if aspect and 0 in aspect:
            aspect = None
    overscan = bool(unit["overscan_appropriate_flag"]) if unit["overscan_info_present_flag"] else None
    timing = None
    if unit["num_units_in_tick"] and unit["time_scale"]:
        timing = {"units": unit["num_units_in_tick"], "scale": unit["time_scale"]}
        timing["is_fixed"] = bool(unit["fixed_frame_rate_flag"])
    buffering = None
    if unit["bitstream_restriction_flag"]:
        buffering = {"reordered": unit["max_num_reorder_frames"], "held": unit["max_dec_frame_buffering"]}
    return {
        "aspect": aspect,
        "can_overscan": overscan,
        "color": color(unit),
        "siting": SITINGS[unit["chroma_sample_loc_type_top_field"]],
        "timing": timing,
        "buffering": buffering,
    }


def color(unit):
    numbers = {"primaries": "colour_primaries", "transfer": "transfer_characteristics", "matrix": "matrix_coefficients"}
    is_there = unit["colour_description_present_flag"]
    color = {name: unit[number] if is_there else 2 for name, number in numbers.items()}
    return {**color, "range": "Full" if unit["video_full_range_flag"] else "Limited"}


def sequence(unit):
    """What the crate has to say about a sequence parameter set, and the format of its pictures."""
    # Only the High profiles have it. The others are 4:2:0.
    layout = LAYOUTS[unit.get("chroma_format_idc", 1)]
    if unit["pic_order_cnt_type"] == 0:
        order = {"bits": unit["log2_max_pic_order_cnt_lsb_minus4"] + 4}
    elif unit["pic_order_cnt_type"] == 1:
        count = unit["num_ref_frames_in_pic_order_cnt_cycle"]
        order = {
            "is_exact": bool(unit["delta_pic_order_always_zero_flag"]),
            "for_unneeded": unit["offset_for_non_ref_pic"],
            "for_bottom": unit["offset_for_top_to_bottom_field"],
            "cycle": [unit[f"offset_for_ref_frame[{index}]"] for index in range(count)],
        }
    else:
        order = "AsStored"
    interlacing = "None"
    if not unit["frame_mbs_only_flag"]:
        interlacing = "Macroblocks" if unit["mb_adaptive_frame_field_flag"] else "Pictures"
    fields = 1 if unit["frame_mbs_only_flag"] else 2
    wide, high = STEPS[layout]
    hidden = {side: unit[f"frame_crop_{side}_offset"] for side in ("left", "right", "top", "bottom")}
    hidden = {side: offset * (wide if side in ("left", "right") else high * fields) for side, offset in hidden.items()}
    width = unit["pic_width_in_mbs_minus1"] + 1
    height = (unit["pic_height_in_map_units_minus1"] + 1) * fields
    lists = None
    if unit["seq_scaling_matrix_present_flag"]:
        lists = names(scaling(unit, "seq", 6 + eights(layout), DEFAULTS))
    bits = unit["bit_depth_luma_minus8"] + 8, unit["bit_depth_chroma_minus8"] + 8
    said = {
        "id": unit["seq_parameter_set_id"],
        "profile": unit["profile_idc"],
        "constraints": sum(unit[f"constraint_set{index}_flag"] << (7 - index) for index in range(6)),
        "level": unit["level_idc"],
        "layout": layout,
        "has_separate_planes": bool(unit["separate_colour_plane_flag"]),
        "luma_bits": bits[0],
        "chroma_bits": bits[1],
        "has_lossless": bool(unit["qpprime_y_zero_transform_bypass_flag"]),
        "scaling": lists,
        "frame_num_bits": unit["log2_max_frame_num_minus4"] + 4,
        "order": order,
        "references": unit["max_num_ref_frames"],
        "has_gaps": bool(unit["gaps_in_frame_num_allowed_flag"]),
        "width": width,
        "height": height,
        "interlacing": interlacing,
        "has_coarse_direct": bool(unit["direct_8x8_inference_flag"]),
        "hidden": hidden,
        "usability": usability(unit),
    }
    form = {
        "width": width * 16 - hidden["left"] - hidden["right"],
        "height": height * 16 - hidden["top"] - hidden["bottom"],
        "layout": layout,
        "luma_bits": bits[0],
        "chroma_bits": bits[0] if said["has_separate_planes"] else bits[1],
        "siting": {"Yuv420": SITINGS[unit["chroma_sample_loc_type_top_field"]], "Yuv422": "TopLeft"}.get(
            layout, "Unspecified"
        ),
        "color": color(unit),
    }
    return said, form


def picture(unit, said):
    """What the crate has to say about a picture parameter set that goes with a sequence."""
    before = said["scaling"]
    before = before["four"] + before["eight"] if before else None
    lists = before or FLAT
    if unit["pic_scaling_matrix_present_flag"]:
        count = 6 + eights(said["layout"]) * unit["transform_8x8_mode_flag"]
        lists = scaling(unit, "pic", count, before or DEFAULTS)
    blue = unit["chroma_qp_index_offset"]
    return {
        "id": unit["pic_parameter_set_id"],
        "sequence": unit["seq_parameter_set_id"],
        "entropy": "Cabac" if unit["entropy_coding_mode_flag"] else "Cavlc",
        "has_bottom_order": bool(unit["bottom_field_pic_order_in_frame_present_flag"]),
        "references": [unit[f"num_ref_idx_l{index}_default_active_minus1"] + 1 for index in (0, 1)],
        "is_weighted": bool(unit["weighted_pred_flag"]),
        "mix": ["Even", "Stored", "ByDistance"][unit["weighted_bipred_idc"]],
        "quantizer": unit["pic_init_qp_minus26"] + 26,
        "chroma_offsets": [blue, unit.get("second_chroma_qp_index_offset", blue)],
        "has_deblocking": bool(unit["deblocking_filter_control_present_flag"]),
        "is_intra_constrained": bool(unit["constrained_intra_pred_flag"]),
        "has_redundant": bool(unit["redundant_pic_cnt_present_flag"]),
        "has_eight": bool(unit["transform_8x8_mode_flag"]),
        "scaling": names(lists),
    }


def reference_lists(unit, kind, usual, has_weights):
    lists = []
    apart, long_term = iter(unit.all["abs_diff_pic_num_minus1"]), iter(unit.all["long_term_pic_num"])
    # Both lists use the same names, and the end of each is a 3.
    moves = [[]]
    for number in unit.all["modification_of_pic_nums_idc"]:
        if number == 3:
            moves.append([])
        else:
            value = next(long_term) if number == 2 else next(apart) + 1
            moves[-1].append((["Lower", "Higher", "LongTerm"][number], value))
    moves = iter(moves)
    shifts = [unit["luma_log2_weight_denom"], unit["chroma_log2_weight_denom"]]
    for index in range({"I": 0, "P": 1, "B": 2}[kind]):
        length = usual[index]
        if unit["num_ref_idx_active_override_flag"]:
            length = unit[f"num_ref_idx_l{index}_active_minus1"] + 1
        weights = []
        for entry in range(length if has_weights else 0):
            factors, offsets = [1 << shifts[0], 1 << shifts[1], 1 << shifts[1]], [0, 0, 0]
            if unit[f"luma_weight_l{index}_flag[{entry}]"]:
                factors[0] = unit[f"luma_weight_l{index}[{entry}]"]
                offsets[0] = unit[f"luma_offset_l{index}[{entry}]"]
            if unit[f"chroma_weight_l{index}_flag[{entry}]"]:
                factors[1:] = [unit[f"chroma_weight_l{index}[{entry}][{plane}]"] for plane in (0, 1)]
                offsets[1:] = [unit[f"chroma_offset_l{index}[{entry}][{plane}]"] for plane in (0, 1)]
            weights.append({"factors": factors, "offsets": offsets})
        moved = next(moves) if unit[f"ref_pic_list_modification_flag_l{index}"] else []
        lists.append({"len": length, "moves": moved, "weights": weights})
    return lists, shifts if has_weights else [0, 0], long_term


def marking(unit, long_term):
    if unit["nal_ref_idc"] == 0:
        return "None"
    if unit["nal_unit_type"] == 5:
        return {
            "hides_earlier": bool(unit["no_output_of_prior_pics_flag"]),
            "is_long_term": bool(unit["long_term_reference_flag"]),
        }
    if not unit["adaptive_ref_pic_marking_mode_flag"]:
        return "Oldest"
    apart, indices = iter(unit.all["difference_of_pic_nums_minus1"]), iter(unit.all["long_term_frame_idx"])
    marks = []
    for number in unit.all["memory_management_control_operation"]:
        if number == 1:
            marks.append(("Forget", next(apart) + 1))
        elif number == 2:
            marks.append(("ForgetLongTerm", next(long_term)))
        elif number == 3:
            marks.append({"lower": next(apart) + 1, "index": next(indices)})
        elif number == 4:
            marks.append(("LimitLongTerm", unit["max_long_term_frame_idx_plus1"]))
        elif number == 5:
            marks.append("ForgetAll")
        elif number == 6:
            marks.append(("KeepLongTerm", next(indices)))
    return ("Steps", marks)


def slice_(unit, said, pic, last):
    """What the crate has to say about a slice."""
    kind = "PBI"[unit["slice_type"] % 5]
    structure = "Frame"
    if unit["field_pic_flag"]:
        structure = "BottomField" if unit["bottom_field_flag"] else "TopField"
    is_paired = said["interlacing"] == "Macroblocks" and structure == "Frame"
    is_idr = unit["nal_unit_type"] == 5
    place = "AsStored"
    if "bits" in said["order"]:
        place = {"low": unit["pic_order_cnt_lsb"], "bottom": unit["delta_pic_order_cnt_bottom"]}
    elif "cycle" in said["order"]:
        place = {"changes": [unit["delta_pic_order_cnt[0]"], unit["delta_pic_order_cnt[1]"]]}
    has_weights = (kind == "P" and pic["is_weighted"]) or (kind == "B" and pic["mix"] == "Stored")
    lists, shifts, long_term = reference_lists(unit, kind, pic["references"], has_weights)
    has_table = pic["entropy"] == "Cabac" and kind != "I"
    line = {
        "first": unit["first_mb_in_slice"] * (2 if is_paired else 1),
        "kind": kind,
        "importance": unit["nal_ref_idc"],
        "plane": unit["colour_plane_id"],
        "frame_num": unit["frame_num"],
        "structure": structure,
        "idr": unit["idr_pic_id"] if is_idr else None,
        "place": place,
        "redundant": unit["redundant_pic_cnt"],
        "is_direct_spatial": bool(unit["direct_spatial_mv_pred_flag"]),
        "lists": lists,
        "weight_shifts": shifts,
        "marking": marking(unit, long_term),
        "cabac_table": unit["cabac_init_idc"] if has_table else None,
        "quantizer": pic["quantizer"] + unit["slice_qp_delta"],
        "deblocking": {
            "edges": EDGES[unit["disable_deblocking_filter_idc"]],
            "alpha": unit["slice_alpha_c0_offset_div2"] * 2,
            "beta": unit["slice_beta_offset_div2"] * 2,
        },
    }
    # Section 7.4.1.2.4.
    same = ["frame_num", "structure", "idr", "place"]
    now = [line[name] for name in same] + [line["importance"] == 0, pic["id"], pic["sequence"]]
    return {"starts_picture": now != last, **line}, now


def debug(value):
    """A value as Rust's `{:?}` prints it, without the names of structs and of variants with fields."""
    if isinstance(value, bool):
        return str(value).lower()
    if isinstance(value, dict):
        return "{ " + ", ".join(f"{name}: {debug(field)}" for name, field in value.items()) + " }"
    if isinstance(value, list):
        return "[" + ", ".join(map(debug, value)) + "]"
    if isinstance(value, tuple) and isinstance(value[0], str):
        return f"{value[0]}({debug(value[1])})"
    if isinstance(value, tuple):
        return "(" + ", ".join(map(debug, value)) + ")"
    return str(value)


def expected(path):
    """The lines that the crate has to print for a stream."""
    sequences, pictures = {}, {}
    last_sequence = last_form = last_picture = last = None
    for title, unit in units(path):
        if title == "Sequence Parameter Set":
            sequences[unit["seq_parameter_set_id"]] = unit
        elif title == "Picture Parameter Set":
            pictures[unit["pic_parameter_set_id"]] = unit
        # Slices of type 19 are those of the alpha channel, a picture of its own.
        elif title == "Slice Header" and unit["nal_unit_type"] != 19:
            stored = pictures[unit["pic_parameter_set_id"]]
            if stored["num_slice_groups_minus1"]:
                yield "Error: pictures with several slice groups can't be read"
                continue
            if unit["slice_type"] % 5 > 2:
                yield "Error: slices of type SP or SI can't be read"
                continue
            said, form = sequence(sequences[stored["seq_parameter_set_id"]])
            pic = picture(stored, said)
            if said != last_sequence:
                yield debug(said)
            if form != last_form:
                yield debug(form)
            if pic != last_picture:
                yield debug(pic)
            last_sequence, last_form, last_picture = said, form, pic
            line, last = slice_(unit, said, pic, last)
            yield debug(line)


def without_some(line):
    """`line` with the contents of each `Some(...)` in its place."""
    while (start := line.find("Some(")) >= 0:
        depth, end = 1, start + 5
        while depth:
            depth += {"(": 1, ")": -1}.get(line[end], 0)
            end += 1
        line = line[:start] + line[start + 5 : end - 1] + line[end:]
    return line


def printed(path):
    """What the crate prints for a stream, in the form that `debug` gives. Each set comes once in a row."""
    made = subprocess.run([READER, path], capture_output=True, text=True)
    if made.returncode:
        yield made.stderr.strip()
    last = {}
    for line in made.stdout.splitlines():
        name = line.split(" ", 1)[0]
        line = re.sub(r"\w+ \{", "{", without_some(line))
        # Partitions have a header as well, but ffmpeg doesn't read it.
        if "data partitions" in line or name in ("SequenceSet", "Format", "PictureSet") and last.get(name) == line:
            continue
        last[name] = line
        yield line


def oddly_started(lines):
    """How many of these slices start a picture elsewhere than at its first macroblock, or the other way round."""
    primary = [line for line in lines if line.startswith("{ starts") and "redundant: 0," in line]
    return sum(("starts_picture: true" in line) != (", first: 0," in line and "plane: 0," in line) for line in primary)


def check(path):
    """What is wrong with a stream, if anything, and how many slices it has: read, refused, and oddly started."""
    try:
        theirs = list(expected(path))
    except KeyError as missing:
        return f"ffmpeg finds no parameter set {missing}", (0, 0, 0)
    ours = list(printed(path))
    read = sum(line.startswith("{ starts") for line in theirs)
    counts = (read, sum(line.startswith("Error") for line in theirs), oddly_started(ours))
    if ours and not theirs:
        return UNOPENED, counts
    for index, (our, their) in enumerate(zip(ours, theirs)):
        if our != their:
            at = next((at for at, pair in enumerate(zip(our, their)) if pair[0] != pair[1]), 0)
            start = max(at - 60, 0)
            return f"line {index}\n  ours: {our[start:at + 60]}\n  theirs: {their[start:at + 60]}", counts
    if len(ours) != len(theirs):
        return f"we find {len(ours)} lines, and ffmpeg {len(theirs)}", counts
    return None if theirs else "no slices", counts


def main():
    command = ["cargo", "build", "--quiet", "--release", "--manifest-path", ROOT / "Cargo.toml"]
    command += ["--target-dir", ROOT / "target", "-p", "media-h264", "--example", "headers"]
    subprocess.run(command, check=True)
    files = sys.argv[1:]
    with ProcessPoolExecutor(16) as pool:
        results = list(pool.map(check, files))
    problems = sum(problem not in (None, UNOPENED) for problem, _ in results)
    unopened = sum(problem == UNOPENED for problem, _ in results)
    for file, (problem, (_, refused, odd)) in zip(files, results):
        if problem:
            print(f"{file}: {problem}")
        if refused:
            print(f"{file}: {refused} slices are refused")
        if odd:
            print(f"{file}: {odd} slices are in no order")
    read, refused, _ = (sum(counts) for counts in zip(*(counts for _, counts in results)))
    right = len(files) - problems - unopened
    print(f"{right} of {len(files)} streams are right, with {read} slices read and {refused} refused")
    print(f"{problems} are wrong, and ffmpeg doesn't open {unopened}")
    sys.exit(bool(problems))


if __name__ == "__main__":
    main()
