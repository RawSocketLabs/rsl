#!/usr/bin/env python3
"""Check what media-png decodes against ffmpeg and libpng.

pngdecodecheck.py <folder> [FILE...]

Makes PNG files of all kinds with ffmpeg, and with libpng, which is in ImageMagick: with every number of bits, tables of
colors, transparent colors, and interlaced. Files named after the folder are used, too. Then ImageMagick has to find the
same samples in each, and so does ffmpeg, after it has checked all checksums. It is not asked for gray images with fewer
than 8 bits and a transparent color, of which it doesn't see all. Files that one of them refuses are listed, but are no
fault.
"""

from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
FFMPEG = ["ffmpeg", "-v", "error", "-y"]

SOURCES = {
    "test": "testsrc2=s={}:d=1",
    "fractal": "mandelbrot=s={}",
    "noise": "testsrc2=s={}:d=1,noise=alls=60:all_seed=1",
}
SIZES = ["16x16", "17x200", "641x33", "1280x720"]

# What ffmpeg makes: the pixels, and options.
OWN = {
    **{pixels: (pixels, []) for pixels in ("gray", "ya8", "gray16be", "ya16be", "rgb24", "rgba", "rgb48be", "rgba64be")},
    "monob": ("monob", []),
    "pal8": ("pal8", []),
    "rgb24-mixed": ("rgb24", ["-pred", "mixed"]),
    "rgba64be-average": ("rgba64be", ["-pred", "avg"]),
    "rgb24-interlaced": ("rgb24", ["-flags", "+ildct"]),
}

# What libpng makes: the kind of pixels, the bits, and whether a color is transparent.
KINDS = [
    *((0, bits, is_clear) for bits in (1, 2, 4, 8, 16) for is_clear in (False, True)),
    *((3, bits, is_clear) for bits in (1, 2, 4, 8) for is_clear in (False, True)),
    *((kind, bits, False) for kind in (2, 4, 6) for bits in (8, 16)),
]

# How ffmpeg and ImageMagick name each kind of picture, by how many bytes a sample has.
NAMES = {
    "Gray": (("gray", "gray16be"), "gray"),
    "Gray alpha": (("ya8", "ya16be"), "graya"),
    "Rgb": (("rgb24", "rgb48be"), "rgb"),
    "Rgb alpha": (("rgba", "rgba64be"), "rgba"),
}


def make(folder, name, source):
    """The files that are made of an image."""
    graph, _, filters = source.partition(",")
    start = [*FFMPEG, "-f", "lavfi", "-i", graph, "-vf", filters or "null", "-frames:v", "1"]
    for kind, (pixels, options) in OWN.items():
        path = folder / f"{name}-ffmpeg-{kind}.png"
        subprocess.run([*start, "-pix_fmt", pixels, *options, path], check=True)
        yield path
    first = folder / f"{name}-ffmpeg-rgba64be.png"
    for kind, bits, is_clear in KINDS:
        for interlacing in ("None", "PNG"):
            path = folder / f"{name}-libpng-{kind}-{bits}-{is_clear}-{interlacing}.png"
            command = ["magick", first, "-interlace", interlacing]
            if kind < 4:
                command += ["-alpha", "off"]
            if kind in (0, 4):
                command += ["-colorspace", "Gray"]
            if kind == 3:
                command += ["-colors", str(1 << bits)]
            if is_clear:
                command += ["-fuzz", "20%", "-transparent", "black"]
            command += ["-define", f"png:color-type={kind}", "-define", f"png:bit-depth={bits}", path]
            subprocess.run(command, check=True, capture_output=True)
            yield path


def differences(path, ours, layout, size, is_small):
    """What the other programs find in a file that is not the same."""
    names, name = NAMES[layout]
    if not (is_small and layout == "Gray alpha"):
        command = [*FFMPEG, "-xerror", "-err_detect", "crccheck", "-i", path, "-frames:v", "1"]
        command += ["-f", "rawvideo", "-pix_fmt", names[size - 1], "-"]
        theirs = subprocess.run(command, capture_output=True)
        if theirs.returncode or not theirs.stdout:
            yield "refused by ffmpeg"
        elif theirs.stdout != ours:
            yield "other samples than ffmpeg"
    # It keeps what files say of their colors in mind, and would convert them. The first image is all that counts.
    command = ["magick", f"png:{path}[0]", "-set", "colorspace", "sRGB" if "Rgb" in layout else "Gray"]
    command += ["-depth", str(8 * size), "-endian", "MSB", f"{name}:-"]
    theirs = subprocess.run(command, capture_output=True)
    if theirs.returncode or not theirs.stdout:
        yield "refused by ImageMagick"
    elif theirs.stdout != ours:
        yield "other samples than ImageMagick"


def check(path, new, said):
    """What is wrong with what was decoded of a file, and its kind."""
    shape, _, rest = said.partition(", ")
    words = shape.split()
    if len(words) < 4 or not words[0].isdigit():
        return [f"we: {said}"], None
    layout, bits = " ".join(words[2:-1]), int(words[-1])
    problems = [f"we: {said}"] if "damaged" in rest else []
    # The bit depth and color type of the file, and at the end whether it is interlaced.
    header = path.read_bytes()[24:29]
    problems += differences(path, new.read_bytes(), layout, bits // 8, header[0] < 8)
    return problems, (header[1], header[0], header[4])


def main():
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    command = ["cargo", "build", "--quiet", "--release", "--manifest-path", ROOT / "Cargo.toml"]
    command += ["--target-dir", ROOT / "target", "-p", "media-png", "--example", "png_to_raw"]
    subprocess.run(command, check=True)
    names = [(f"{name}-{size}", source.format(size)) for name, source in SOURCES.items() for size in SIZES]
    # None of the sources can be this small.
    names.append(("test-1x1", "testsrc2=s=64x64:d=1,crop=1:1:exact=1"))
    with ThreadPoolExecutor(16) as pool:
        made = pool.map(lambda job: list(make(folder, *job)), names)
        paths = [path for some in made for path in some] + [Path(file).resolve() for file in sys.argv[2:]]
        news = [folder / f"{number}.raw" for number in range(len(paths))]
        lines = []
        for start in range(0, len(paths), 200):
            command = [ROOT / "target/release/examples/png_to_raw"]
            pairs = zip(paths[start : start + 200], news[start : start + 200])
            command += [side for pair in pairs for side in pair]
            lines += subprocess.run(command, check=True, capture_output=True, text=True).stdout.splitlines()
        said = [line.removeprefix(f"{path}: ") for path, line in zip(paths, lines, strict=True)]
        results = list(pool.map(check, paths, news, said))
    counts = Counter()
    for path, (problems, kind) in zip(paths, results):
        counts[kind] += 1
        for problem in problems:
            print(f"{path}: {problem}")
    wrong = sum(any(not problem.startswith("refused") for problem in problems) for problems, _ in results)
    refused = sum(problems != [] for problems, _ in results) - wrong
    print(f"{len(paths) - wrong - refused} of {len(paths)} files are right, {refused} more are refused by others")
    kinds = sorted(kind for kind in counts if kind)
    print("color type, bits, interlaced:", ", ".join(f"{kind}: {counts[kind]}" for kind in kinds))
    sys.exit(bool(wrong))


main()
