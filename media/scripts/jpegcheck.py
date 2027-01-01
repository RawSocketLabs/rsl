#!/usr/bin/env -S uv run --quiet --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy", "pillow"]
# ///
"""Check media-jpeg against ffmpeg and libjpeg on images of many kinds.

jpegcheck.py <folder> [FILE...]

Makes images with ffmpeg, in gray and RGB, of many sizes. The crate encodes each, and the first picture of any files
named after the folder, at several qualities and with both ways to store colors. Then

- ffmpeg has to decode each file without a word,
- libjpeg-turbo, which is in Pillow, has to read the same steps from it that it uses itself for that quality,
- what libjpeg decodes may not be further from the image than what it makes of its own file for that quality.

libjpeg makes its files with codes for the image, too. The last lines say how large
our files are next to its own, and how far they all are from their images.
"""

from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from io import BytesIO
from pathlib import Path
import subprocess
import sys

from PIL import Image, ImageFile
import numpy

ROOT = Path(__file__).resolve().parents[2]
FFMPEG = ["ffmpeg", "-v", "error", "-y"]

SOURCES = {
    "test": "testsrc2=s={}:d=1",
    "fractal": "mandelbrot=s={}",
    "gradients": "gradients=s={}:seed=1:d=1",
    "bars": "smptehdbars=s={}:d=1",
    "noise": "testsrc2=s={}:d=1,noise=alls=30:all_seed=1",
    "blurred": "mandelbrot=s={},gblur=sigma=3",
}
SIZES = ["16x16", "17x200", "641x33", "1920x1080"]
QUALITIES = [1, 25, 50, 75, 90, 95, 100]

# How the crate names each kind of image, and Pillow its colors.
KINDS = [("gray", "half", -1), ("rgb", "half", 2), ("rgb", "full", 0)]

# How much larger the mean square of what is wrong may be than for libjpeg's file: as a part of it, and added. Both round
# to the nearest number, so either can be ahead by chance, most of all in a small image.
WORSE = 0.1, 0.1


def images(files):
    """The name of each image, what ffmpeg reads it from and how it filters it."""
    for name, source in SOURCES.items():
        for size in SIZES:
            graph, *filters = source.format(size).split(",")
            yield f"{name}-{size}", ["-f", "lavfi", "-i", graph], filters
    for number, file in enumerate(files):
        yield f"{number}-{Path(file).stem}", ["-i", file], []


def raw(source, filters, layout):
    """The first picture of a source."""
    pixels, codec = {"gray": ("gray", "pgm"), "rgb": ("rgb24", "ppm")}[layout]
    filters = ["-vf", ",".join([*filters, f"format={pixels}"])]
    command = [*FFMPEG, *source, *filters, "-frames:v", "1", "-f", "image2pipe", "-c:v", codec, "-"]
    image = Image.open(BytesIO(subprocess.run(command, check=True, capture_output=True).stdout))
    # Threads that share it can't do this at the same time.
    image.load()
    return image


def distance(image, decoded):
    """The mean square of what is wrong with what a file has."""
    away = numpy.asarray(image, float) - numpy.asarray(decoded, float)
    return numpy.mean(away**2)


def check(encoder, folder, name, image, kind, quality):
    """What is wrong with one file, if anything, and else its size and distance, and those of libjpeg's."""
    layout, colors, sampling = kind
    ours = folder / f"{name}-{layout}-{colors}-{quality}.jpg"
    command = [encoder, *map(str, image.size), layout, colors, str(quality), ours]
    made = subprocess.run(command, input=image.tobytes(), capture_output=True)
    if made.returncode:
        return made.stderr.decode().strip(), None
    command = ["ffmpeg", "-v", "warning", "-xerror", "-err_detect", "explode", "-i", ours, "-f", "null", "-"]
    seen = subprocess.run(command, capture_output=True)
    if seen.returncode or seen.stderr:
        return "ffmpeg: " + (seen.stderr.decode().strip() or "no picture"), None

    options = {} if layout == "gray" else {"subsampling": sampling}
    # Saving changes the image, so that threads can't share it.
    image.copy().save(other := BytesIO(), "JPEG", quality=quality, optimize=True, **options)
    files = ours.read_bytes(), other.getvalue()
    ours, theirs = (Image.open(BytesIO(file)) for file in files)
    if ours.quantization != theirs.quantization:
        return "other steps than libjpeg's", None
    wrong = distance(image, ours), distance(image, theirs)
    if wrong[0] > wrong[1] * (1 + WORSE[0]) + WORSE[1]:
        return f"{wrong[0]:.3f} is wrong where it is {wrong[1]:.3f} for libjpeg", None
    return None, (*map(len, files), *wrong)


def main():
    # Pillow makes too little room for some files otherwise.
    ImageFile.MAXBLOCK = 1 << 24
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    command = ["cargo", "build", "--quiet", "--release", "--manifest-path", ROOT / "Cargo.toml"]
    command += ["--target-dir", ROOT / "target", "-p", "media-jpeg", "--example", "raw_to_jpeg"]
    subprocess.run(command, check=True)
    encoder = ROOT / "target/release/examples/raw_to_jpeg"

    with ThreadPoolExecutor(16) as pool:
        sources = [(image, layout) for image in images(sys.argv[2:]) for layout in ("gray", "rgb")]
        pictures = pool.map(lambda job: raw(*job[0][1:], job[1]), sources)
        pictures = {(image[0], layout): picture for (image, layout), picture in zip(sources, pictures)}
        jobs = [
            (name, picture, kind, quality)
            for (name, layout), picture in pictures.items()
            for kind in KINDS
            if kind[0] == layout
            for quality in QUALITIES
        ]
        results = list(pool.map(lambda job: check(encoder, folder, *job), jobs))

    problems = 0
    groups = defaultdict(list)
    for (name, _, kind, quality), (problem, numbers) in zip(jobs, results):
        if problem:
            problems += 1
            print(f"{name} {kind[0]} {kind[1]} {quality}: {problem}")
        else:
            groups[kind[:2]].append(numbers)
    print(f"{len(jobs) - problems} of {len(jobs)} files are right")
    for (layout, colors), numbers in groups.items():
        ours, theirs, wrong, other = map(sum, zip(*numbers))
        print(f"{layout} {colors}: {ours / theirs:.2%} of the bytes of libjpeg's, with {wrong / other:.2%} of what is wrong")
    sys.exit(bool(problems))


main()
