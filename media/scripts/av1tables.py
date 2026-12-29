#!/usr/bin/env python3
"""Writes the tables of media/codecs/av1/src/tile/starts.rs from the text of the AV1 standard, and checks the tables that
the crate computes instead.

    pdftotext -layout av1-spec.pdf av1.txt
    av1tables.py av1.txt media/codecs/av1/src/tile/starts.rs

The standard is version 1.0.0 with Errata 1, https://aomediacodec.github.io/av1-spec/av1-spec.pdf. With `--check`, the
file is compared instead of written. `rustfmt` shapes the lines, so that it has to be on the PATH.

Plain python3 with the standard library only: it reads one text file and runs once per edition of the standard.
"""

from pathlib import Path
import re
import subprocess
import sys

# The structures of cdfs.rs with their fields: from which tables they come, and how many arrays of how many each has. The
# last number is that of values. Several tables make one more dimension in front.
MODES = {
    "key_mode": (["Intra_Frame_Y_Mode"], (5, 5, 13)),
    "chroma_mode": (["Uv_Mode_Cfl_Not_Allowed"], (13, 13)),
    "chroma_mode_or_luma": (["Uv_Mode_Cfl_Allowed"], (13, 14)),
    "angle": (["Angle_Delta"], (8, 7)),
    "luma_signs": (["Cfl_Sign"], (8,)),
    "luma_share": (["Cfl_Alpha"], (6, 16)),
    "is_copy": (["Intrabc"], (2,)),
    "partition_8": (["Partition_W8"], (4, 4)),
    "partition": (["Partition_W16", "Partition_W32", "Partition_W64"], (3, 4, 10)),
    "partition_128": (["Partition_W128"], (4, 8)),
    "transform_depth_8": (["Tx_8x8"], (3, 2)),
    "transform_depth": (["Tx_16x16", "Tx_32x32", "Tx_64x64"], (3, 3, 3)),
    "is_split": (["Txfm_Split"], (21, 2)),
    "has_filter": (["Filter_Intra"], (22, 2)),
    "filter": (["Filter_Intra_Mode"], (5,)),
    "segment": (["Segment_Id"], (3, 8)),
    "is_empty": (["Skip"], (3, 2)),
    "quantizer_change": (["Delta_Q"], (4,)),
    "filter_change": (["Delta_Lf"], (4,)),
    "filter_changes": (["Delta_Lf"] * 4, (4, 4)),
    "transform_7": (["Intra_Tx_Type_Set1"], (2, 13, 7)),
    "transform_5": (["Intra_Tx_Type_Set2"], (3, 13, 5)),
    "has_wiener": (["Use_Wiener"], (2,)),
    "has_self_guided": (["Use_Sgrproj"], (2,)),
    "restorer": (["Restoration_Type"], (3,)),
}
PALETTES = {
    "has_luma": (["Palette_Y_Mode"], (7, 3, 2)),
    "has_chroma": (["Palette_Uv_Mode"], (2, 2)),
    "size": (["Palette_Y_Size", "Palette_Uv_Size"], (2, 7, 7)),
} | {
    f"color_{size}": (
        [f"Palette_Size_{size}_Y_Color", f"Palette_Size_{size}_Uv_Color"],
        (2, 5, size),
    )
    for size in range(2, 9)
}
COEFFICIENTS = {
    "is_zero": (["Txb_Skip"], (5, 13, 2)),
    "end_16": (["Eob_Pt_16"], (2, 2, 5)),
    "end_32": (["Eob_Pt_32"], (2, 2, 6)),
    "end_64": (["Eob_Pt_64"], (2, 2, 7)),
    "end_128": (["Eob_Pt_128"], (2, 2, 8)),
    "end_256": (["Eob_Pt_256"], (2, 2, 9)),
    "end_512": (["Eob_Pt_512"], (2, 10)),
    "end_1024": (["Eob_Pt_1024"], (2, 11)),
    "is_later": (["Eob_Extra"], (5, 2, 9, 2)),
    "is_negative": (["Dc_Sign"], (2, 3, 2)),
    "last": (["Coeff_Base_Eob"], (5, 2, 4, 3)),
    "level": (["Coeff_Base"], (5, 2, 42, 4)),
    "more": (["Coeff_Br"], (5, 2, 21, 4)),
}


def numbers(text, name):
    """The nested lists of a table, as `{` and `}` say, wherever in the text it is."""
    [start] = [
        found.end() for found in re.finditer(rf"^{name}\s*\[[^={{}}]*\]\s*=\s*", text, re.M)
    ]
    depth, stack = 0, [[]]
    for token in re.finditer(r"[{},]|-?\d+(?:\s*\*\s*\d+)?|[^\s]", text[start:]):
        token = token.group()
        if token == "{":
            stack.append([])
        elif token == "}":
            done = stack.pop()
            stack[-1].append(done)
            if len(stack) == 1:
                return stack[0][0]
        elif token != ",":
            factors = [int(factor) for factor in token.split("*")]
            stack[-1].append(factors[0] * (factors[1] if len(factors) == 2 else 1))
    raise SystemExit(f"{name} doesn't end")


def checked(table, shape, name):
    """Makes sure that a table has a shape, and that its numbers can be a distribution. Drops the counters."""
    if len(shape) > 1:
        assert len(table) == shape[0], f"{name}: {len(table)} parts instead of {shape[0]}"
        return [checked(part, shape[1:], name) for part in table]
    *limits, counter = table
    assert len(limits) == shape[0], f"{name}: {len(limits)} values instead of {shape[0]}"
    assert counter == 0 and limits[-1] == 1 << 15, f"{name}: {table}"
    # Some values never occur, so that some limits are the same as the ones before.
    assert all(a <= b for a, b in zip(limits, limits[1:])), f"{name}: {limits}"
    return limits


def rust(table):
    if isinstance(table[0], int):
        return f"cdf([{', '.join(map(str, table))}])"
    return f"[{', '.join(map(rust, table))}]"


def fields(text, tables, pick=lambda table: table):
    lines = []
    for field, (names, shape) in tables.items():
        parts = [pick(numbers(text, f"Default_{name}_Cdf")) for name in names]
        table = parts if len(names) > 1 else parts[0]
        lines.append(f"{field}: {rust(checked(table, shape, field))},")
    return "\n".join(lines)


def scan(width, height):
    """The order of the coefficients (section 9.2), which the crate computes the same way: diagonals, from the top right
    in high blocks, from the bottom left in wide ones, and in turn in squares."""
    order = []
    for diagonal in range(width + height - 1):
        places = [
            (row, diagonal - row) for row in range(height) if 0 <= diagonal - row < width
        ]
        is_down = diagonal % 2 == 1 if width == height else height > width
        order += places if is_down else places[::-1]
    return [row * width + column for row, column in order]


def check_scans(text):
    sizes = re.findall(r"^Default_Scan_(\d+)x(\d+)\[", text, re.M)
    assert len(sizes) == 14, sizes
    for width, height in ((int(width), int(height)) for width, height in sizes):
        name = f"{width}x{height}"
        assert numbers(text, f"Default_Scan_{name}") == scan(width, height), name
        if width * height <= 256 and max(width, height) <= 16:
            rows = list(range(width * height))
            columns = [row * width + column for column in range(width) for row in range(height)]
            assert numbers(text, f"Mrow_Scan_{name}") == rows, name
            assert numbers(text, f"Mcol_Scan_{name}") == columns, name


def main():
    paths = [Path(path) for path in sys.argv[1:] if path != "--check"]
    if len(paths) != 2:
        raise SystemExit(__doc__)
    text = paths[0].read_text().replace("\f", "\n")
    # What stands at the top and the bottom of each page.
    text = re.sub(r"^.*(AV1 Bitstream|Section:|Page \d+ of|Final Deliverable).*$", "", text, flags=re.M)
    text = re.sub(r"^\s*\d+ +(Section|Syntax).*$", "", text, flags=re.M)
    check_scans(text)
    coefficients = [
        f"Coefficients {{ {fields(text, COEFFICIENTS, lambda table: table[index])} }}"
        for index in range(4)
    ]
    source = f"""//! How likely each value is at the start of a stream (section 9.4). `media/scripts/av1tables.py` writes this file.

use super::cdfs::{{cdf, Coefficients, Modes, Palettes}};

/// For what the blocks say about themselves.
pub(super) const MODES: Modes = Modes {{ {fields(text, MODES)} }};

/// For blocks of few colors.
pub(super) const PALETTES: Palettes = Palettes {{ {fields(text, PALETTES)} }};

/// For the coefficients, from the finest quantizers to the coarsest.
pub(super) static COEFFICIENTS: [Coefficients; 4] = [{", ".join(coefficients)}];
"""
    command = ["rustfmt", "--edition", "2024", "--emit", "stdout"]
    source = subprocess.run(command, input=source, text=True, capture_output=True, check=True).stdout
    if "--check" in sys.argv:
        assert paths[1].read_text() == source, "the file differs"
    else:
        paths[1].write_text(source)


if __name__ == "__main__":
    main()
