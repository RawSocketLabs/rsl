#!/usr/bin/env python3
"""Check media-png against ffmpeg on images of many kinds.

pngcheck.py <folder> [FILE...]

Makes images with ffmpeg, in gray and RGB, transparent or not, with 8 and 16 bits, of many sizes. The crate encodes
each, and the first picture of any files named after the folder, and ffmpeg has to decode the same samples from that.
The last line says how large the files are, all together, next to those that ffmpeg makes when it, too, chooses a filter
for every row.
"""

from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
FFMPEG = ["ffmpeg", "-v", "error", "-y"]

# How the crate and ffmpeg name each kind of sample.
KINDS = {
    "gray": ("gray", 8),
    "gray16be": ("gray", 16),
    "rgb24": ("rgb", 8),
    "rgb48be": ("rgb", 16),
    "ya8": ("graya", 8),
    "ya16be": ("graya", 16),
    "rgba": ("rgba", 8),
    "rgba64be": ("rgba", 16),
}

SOURCES = {
    "test": "testsrc2=s={}:d=1",
    "fractal": "mandelbrot=s={}",
    "gradients": "gradients=s={}:seed=1:d=1",
    "bars": "smptehdbars=s={}:d=1",
    "noise": "testsrc2=s={}:d=1,noise=alls=30:all_seed=1",
    "blurred": "mandelbrot=s={},gblur=sigma=3",
}
SIZES = ["16x16", "17x200", "641x33", "1920x1080"]


def images(files):
    """The name of each image, what ffmpeg reads it from and how it filters it."""
    for name, source in SOURCES.items():
        for size in SIZES:
            graph, *filters = source.format(size).split(",")
            yield f"{name}-{size}", ["-f", "lavfi", "-i", graph], filters
    for number, file in enumerate(files):
        yield f"{number}-{Path(file).stem}", ["-i", file], []


def raw(source, filters, pixels):
    """The first picture of a source: its size and its samples."""
    if KINDS[pixels][0].endswith("a"):
        # The darker, the more transparent.
        filters = [*filters, "colorkey=black:0.05:0.7"]
    filters = ["-vf", ",".join([*filters, f"format={pixels}"])]
    # A PAM file has a header with a line for each thing it says, and then what is asked for.
    command = [*FFMPEG, *source, *filters, "-frames:v", "1", "-f", "image2pipe", "-c:v", "pam", "-"]
    made = subprocess.run(command, check=True, capture_output=True).stdout
    header, _, samples = made.partition(b"\nENDHDR\n")
    said = dict(line.split(" ", 1) for line in header.decode().splitlines()[1:])
    return (said["WIDTH"], said["HEIGHT"]), samples


def check(encoder, folder, job):
    """What is wrong with one image, if anything, and the sizes of our file and ffmpeg's."""
    (name, source, filters), pixels = job
    (width, height), samples = raw(source, filters, pixels)
    layout, bits = KINDS[pixels]
    ours, theirs = folder / f"{name}-{pixels}.png", folder / f"{name}-{pixels}-ffmpeg.png"
    command = [encoder, width, height, layout, str(bits), ours]
    made = subprocess.run(command, input=samples, capture_output=True)
    if made.returncode:
        return made.stderr.decode().strip(), None
    # It doesn't look at checksums unless told to.
    command = ["ffmpeg", "-v", "warning", "-xerror", "-err_detect", "crccheck", "-i", ours]
    command += ["-f", "rawvideo", "-pix_fmt", pixels, "-"]
    again = subprocess.run(command, capture_output=True)
    if again.returncode or again.stderr:
        return again.stderr.decode().strip() or "ffmpeg can not decode it", None
    if not samples or again.stdout != samples:
        return "ffmpeg decodes other samples", None
    shape = ["-f", "rawvideo", "-pix_fmt", pixels, "-s", f"{width}x{height}"]
    command = [*FFMPEG, *shape, "-i", "-", "-pred", "mixed", theirs]
    subprocess.run(command, input=samples, check=True)
    return None, (ours.stat().st_size, theirs.stat().st_size)


def main():
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    command = ["cargo", "build", "--quiet", "--release", "--manifest-path", ROOT / "Cargo.toml"]
    command += ["--target-dir", ROOT / "target", "-p", "media-png", "--example", "raw_to_png"]
    subprocess.run(command, check=True)
    encoder = ROOT / "target/release/examples/raw_to_png"
    jobs = [(image, pixels) for image in images(sys.argv[2:]) for pixels in KINDS]
    with ThreadPoolExecutor(16) as pool:
        results = list(pool.map(lambda job: check(encoder, folder, job), jobs))
    problems = 0
    for ((name, *_), pixels), (problem, _) in zip(jobs, results):
        if problem:
            problems += 1
            print(f"{name} {pixels}: {problem}")
    print(f"{len(jobs) - problems} of {len(jobs)} images are right")
    ours, theirs = map(sum, zip(*(sizes for _, sizes in results if sizes)))
    print(f"they take {ours / theirs:.1%} of the bytes that ffmpeg's do")
    sys.exit(bool(problems))


main()
