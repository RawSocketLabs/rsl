#!/usr/bin/env python3
"""Writes the tables of media/codecs/av1/src/tile from the text of the AV1 standard, and checks the tables that the crate
computes instead. These are the files starts.rs, tables.rs and matrices.bin.

    pdftotext -layout av1-spec.pdf av1.txt
    av1tables.py av1.txt media/codecs/av1/src/tile

The standard is version 1.0.0 with Errata 1, https://aomediacodec.github.io/av1-spec/av1-spec.pdf. With `--check`, the
files are compared instead of written. `rustfmt` shapes the lines, so that it has to be on the PATH.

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
    "transform_16": (["Inter_Tx_Type_Set1"], (2, 16)),
    "transform_12": (["Inter_Tx_Type_Set2"], (12,)),
    "transform_2": (["Inter_Tx_Type_Set3"], (4, 2)),
    "has_wiener": (["Use_Wiener"], (2,)),
    "has_self_guided": (["Use_Sgrproj"], (2,)),
    "restorer": (["Restoration_Type"], (3,)),
}
VECTORS = {
    "joint": (["Mv_Joint"], (4,)),
    "sign": (["Mv_Sign"] * 2, (2, 2)),
    "class": (["Mv_Class"], (2, 11)),
    "small": (["Mv_Class0_Bit"] * 2, (2, 2)),
    "bits": (["Mv_Bit"] * 2, (2, 10, 2)),
    "small_fraction": (["Mv_Class0_Fr"], (2, 2, 4)),
    "fraction": (["Mv_Fr"], (2, 4)),
    "small_precise": (["Mv_Class0_Hp"] * 2, (2, 2)),
    "precise": (["Mv_Hp"] * 2, (2, 2)),
}
INTER = {
    "mode": (["Y_Mode"], (4, 13)),
    "segment": (["Segment_Id_Predicted"], (3, 2)),
    "skip": (["Skip_Mode"], (3, 2)),
    "is_inter": (["Is_Inter"], (4, 2)),
    "is_pair": (["Comp_Mode"], (5, 2)),
    "is_opposite": (["Comp_Ref_Type"], (5, 2)),
    "same": (["Uni_Comp_Ref"], (3, 3, 2)),
    "forward": (["Comp_Ref"], (3, 3, 2)),
    "backward": (["Comp_Bwd_Ref"], (3, 2, 2)),
    "single": (["Single_Ref"], (3, 6, 2)),
    "not_new": (["New_Mv"], (6, 2)),
    "not_global": (["Zero_Mv"], (2, 2)),
    "not_nearest": (["Ref_Mv"], (6, 2)),
    "pair": (["Compound_Mode"], (8, 8)),
    "later": (["Drl_Mode"], (3, 2)),
    "intra": (["Inter_Intra"], (3, 2)),
    "intra_mode": (["Inter_Intra_Mode"], (3, 4)),
    "intra_wedge": (["Wedge_Inter_Intra"], (22, 2)),
    "overlap": (["Use_Obmc"], (22, 2)),
    "motion": (["Motion_Mode"], (22, 3)),
    "mask": (["Comp_Group_Idx"], (6, 2)),
    "average": (["Compound_Idx"], (6, 2)),
    "difference": (["Compound_Type"], (22, 2)),
    "wedge": (["Wedge_Index"], (22, 16)),
    "filter": (["Interp_Filter"], (16, 3)),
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


def reset(group, tables):
    """Use the same list as the defaults, so new symbols get their counts reset too."""
    return "\n".join(
        f"self.{group}.{name}.reset_count();" for name in tables if name != "key_mode"
    )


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


def matrices(text):
    """The weights of values (`Quantizer_Matrix`), without those that are parts of others: for each of the 15 levels, and
    for brightness and color, 32 rows of 32 and 16 rows of 32."""
    widths = [4, 8, 16, 32, 4, 8, 8, 16, 16, 32, 4, 16, 8, 32]
    heights = [4, 8, 16, 32, 8, 4, 16, 8, 32, 16, 16, 4, 32, 8]
    everything = numbers(text, "Quantizer_Matrix")
    assert [len(level) for level in everything] == [2] * 15
    chosen = []
    for weights in (weights for level in everything for weights in level):
        start, tables = 0, {}
        for width, height in zip(widths, heights):
            rows = [weights[start + width * row :][:width] for row in range(height)]
            tables[width, height] = rows
            start += width * height
        assert start == len(weights)
        square, wide = tables[32, 32], tables[32, 16]
        for (width, height), table in tables.items():
            # High ones are wide ones with rows and columns swapped, and small ones have every second, fourth or eighth
            # row and column.
            source = square if width == height else wide if width > height else list(zip(*wide))
            across, down = len(source[0]) // width, len(source) // height
            rows = source[max(down // 2 - 1, 0) :: down]
            assert table == [list(row[max(across // 2 - 1, 0) :: across]) for row in rows], (width, height)
        chosen += [weight for row in square + wide for weight in row]
    return bytes(chosen)


def formatted(source):
    command = ["rustfmt", "--edition", "2024", "--emit", "stdout"]
    return subprocess.run(command, input=source, text=True, capture_output=True, check=True).stdout


def constant(doc, name, kind, table):
    shape, inner = "", table
    while isinstance(inner, list):
        shape, inner = shape + f"; {len(inner)}]", inner[0]
    text = str(table)
    kind = "[" * shape.count(";") + kind + "".join(re.findall(r"; \d+\]", shape)[::-1])
    return f"/// {doc}\npub(super) static {name}: {kind} = {text};\n"


def main():
    if not __debug__:
        raise SystemExit("Run without -O so all table checks are enabled")
    paths = [Path(path) for path in sys.argv[1:] if path != "--check"]
    if len(paths) != 2:
        raise SystemExit(__doc__)
    # The left margin in pdftotext -layout varies from page to page.
    text = "\n".join(line.lstrip() for line in paths[0].read_text().splitlines())
    # What stands at the top and the bottom of each page.
    text = re.sub(r"^.*(AV1 Bitstream|Section:|Page \d+ of|Final Deliverable).*$", "", text, flags=re.M)
    text = re.sub(r"^\s*\d+ +(Section|Syntax).*$", "", text, flags=re.M)
    text = re.sub(r"/\*.*?\*/", "", text, flags=re.S)
    text = re.sub(r"-[ \t]+(?=\d)", "-", text)
    check_scans(text)
    coefficients = [
        f"Coefficients {{ {fields(text, COEFFICIENTS, lambda table: table[index])} }}"
        for index in range(4)
    ]
    starts = f"""//! How likely each value is at the start of a stream (section 9.4). `media/scripts/av1tables.py` writes this file.

use super::cdfs::{{cdf, Cdfs, Coefficients, InterModes, Modes, Palettes, Reset, Vectors}};

/// For what the blocks say about themselves.
pub(super) const MODES: Modes = Modes {{ {fields(text, MODES)} }};

/// For differences from predicted motion.
pub(super) const VECTORS: Vectors = Vectors {{ {fields(text, VECTORS)} }};

/// For frames predicted from others.
pub(super) const INTER: InterModes = InterModes {{ {fields(text, INTER)} }};

/// For blocks of few colors.
pub(super) const PALETTES: Palettes = Palettes {{ {fields(text, PALETTES)} }};

/// For the coefficients, from the finest quantizers to the coarsest.
pub(super) static COEFFICIENTS: [Coefficients; 4] = [{", ".join(coefficients)}];

impl Cdfs {{
    /// Prepares the selected tile's probabilities for use by later frames (sections 6.8.2 and 8.2.2).
    pub(super) fn for_next_frame(&mut self) {{
        self.modes.key_mode = MODES.key_mode;
        {reset("modes", MODES)}
        {reset("copies", VECTORS)}
        {reset("motion", VECTORS)}
        {reset("inter", INTER)}
        {reset("palettes", PALETTES)}
        {reset("coefficients", COEFFICIENTS)}
    }}
}}
"""
    smooth = [numbers(text, f"Sm_Weights_Tx_{1 << log}x{1 << log}") for log in range(2, 7)]
    assert [len(weights) for weights in smooth] == [4, 8, 16, 32, 64]
    guided = numbers(text, "Sgr_Params")
    assert len(guided) == 16 and all(
        r0 == 2 * bool(e0) and r1 == bool(e1) for r0, e0, r1, e1 in guided
    )
    filters = numbers(text, "Subpel_Filters")
    warps = numbers(text, "Warped_Filters")
    assert len(filters) == 6 and all(len(f) == 16 for f in filters)
    assert len(warps) == 193
    assert all(len(row) == 8 and sum(row) == 128 for f in [*filters, warps] for row in f)
    directions = ("HORIZONTAL", "VERTICAL", "OBLIQUE27", "OBLIQUE63", "OBLIQUE117", "OBLIQUE153")
    wedges = text
    for index, name in enumerate(directions):
        wedges = wedges.replace(f"WEDGE_{name}", str(index))
    codebook = numbers(wedges, "Wedge_Codebook")
    masters = [numbers(text, f"Wedge_Master_{name}") for name in ("Vertical", "Oblique_Even", "Oblique_Odd")]
    assert len(codebook) == 3 and all(len(group) == 16 for group in codebook)
    assert all(len(row) == 64 and max(row) == 64 for row in masters)
    gaussian = numbers(text, "Gaussian_Sequence")
    assert len(gaussian) == 2048 and all(-2048 <= value < 2048 and value % 4 == 0 for value in gaussian)
    tables = [
        constant("White noise samples for film grain (`Gaussian_Sequence`).", "GAUSSIAN", "i16", gaussian),
        constant("Weights for overlapping edges of 2 to 32 samples (`Obmc_Mask`).", "OVERLAP", "u8",
                 sum((numbers(text, f"Obmc_Mask_{size}") for size in (2, 4, 8, 16, 32)), [])),
        constant("Direction and offsets of a wedge (`Wedge_Codebook`).", "WEDGES", "u8", codebook),
        constant("Vertical and oblique wedge profiles, even and odd rows.", "PROFILES", "u8", masters),
        constant("Number of bits for a wedge index by block size (`Wedge_Bits`).", "WEDGE_BITS", "u8", numbers(text, "Wedge_Bits")),
        constant("Interpolation weights at sixteenth-sample intervals (`Subpel_Filters`).", "SUBPEL", "i16", filters),
        constant("Interpolation weights for warps (`Warped_Filters`).", "WARPED", "i16", warps),
        constant("Reciprocals for motion estimation (`Div_Lut`).", "RECIPROCALS", "i32", numbers(text, "Div_Lut")),
        constant("Weights for mixing an intra prediction (`Ii_Weights_1d`).", "INTRA_WEIGHTS", "u8", numbers(text, "Ii_Weights_1d")),
        constant(
            "The step of the first value for each index, for samples of 8, 10 and 12 bits (`Dc_Qlookup`).",
            "DC_STEPS",
            "u16",
            numbers(text, "Dc_Qlookup"),
        ),
        constant(
            "The step of all other values (`Ac_Qlookup`).", "AC_STEPS", "u16", numbers(text, "Ac_Qlookup")
        ),
        constant(
            "How much the nearer end counts in smooth areas, in 256ths, for lengths of 4, 8, 16, 32 and 64 samples, one\n"
            "/// after the other (`Sm_Weights_Tx_4x4` and so on).",
            "SMOOTH",
            "u8",
            sum(smooth, []),
        ),
        constant(
            "How far a line goes in one direction, in 64ths of a sample, for each sample in the other one. The index is its\n"
            "/// angle in degrees, and angles that aren't used have 0 (`Dr_Intra_Derivative`).",
            "SLOPES",
            "u16",
            numbers(text, "Dr_Intra_Derivative"),
        ),
        constant(
            "How much each of the 7 samples around 4x2 samples counts for each of these, in 16ths, for the 5 filters\n"
            "/// (`Intra_Filter_Taps`).",
            "TAPS",
            "i8",
            numbers(text, "Intra_Filter_Taps"),
        ),
        constant(
            "Weights of the 8 samples around each of the 64 positions between samples (`Upscale_Filter`).",
            "UPSCALE",
            "i16",
            numbers(text, "Upscale_Filter"),
        ),
        constant(
            "Strengths of the 5x5 and 3x3 restoration filters. Zero skips that pass (`Sgr_Params`).",
            "STRENGTHS",
            "i32",
            [[e0, e1] for _, e0, _, e1 in guided],
        ),
    ]
    header = """//! Tables for reconstruction, filters and film grain (sections 7.11, 7.12, 7.16, 7.17 and 7.18).
//! `media/scripts/av1tables.py` writes this file.
"""
    files = {
        "starts.rs": formatted(starts).encode(),
        "tables.rs": formatted("\n".join([header, *tables])).encode(),
        "matrices.bin": matrices(text),
    }
    for name, content in files.items():
        path = paths[1] / name
        if "--check" in sys.argv:
            assert path.read_bytes() == content, f"{name} differs"
        else:
            path.write_bytes(content)


if __name__ == "__main__":
    main()
