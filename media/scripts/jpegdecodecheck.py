#!/usr/bin/env -S uv run --quiet --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy", "pillow"]
# ///
"""Check what media-jpeg decodes against ffmpeg and libjpeg.

jpegdecodecheck.py <folder> [FILE...]

Makes JPEG files of many kinds with libjpeg-turbo, which is in Pillow, and with ffmpeg: gray and in color, with all
sizes of color planes that they can write, with and without restart markers and codes made for the image, in one scan or
finer from scan to scan, and of many qualities and sizes. Files named after the folder are used, too. Then

- ffmpeg has to find the same size and planes in each, and the same samples, or the next ones: the standard leaves the
  rounding to the decoder,
- libjpeg has to find the same in each that has as many samples of each color as pixels. It can only say this for those.

The last lines say how many samples are not the same.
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
    "noise": "testsrc2=s={}:d=1,noise=alls=60:all_seed=1",
}
SIZES = ["16x16", "17x200", "641x33", "1280x720"]
QUALITIES = [1, 30, 75, 92, 100]

# What the crate calls the planes of each of ffmpeg's formats, and how many pixels share a color.
LAYOUTS = {
    "gray": ("Gray", 1, 1),
    "yuvj420p": ("Yuv420", 2, 2),
    "yuvj422p": ("Yuv422", 2, 1),
    "yuvj440p": ("Yuv440", 1, 2),
    "yuvj411p": ("Yuv411", 4, 1),
    "yuvj444p": ("Yuv444", 1, 1),
    "gbrp": ("Rgb", 1, 1),
}

# What Pillow makes: the colors, and options.
KINDS = {
    "gray": ("L", {}),
    "420": ("RGB", {"subsampling": 2}),
    "422": ("RGB", {"subsampling": 1}),
    "444": ("RGB", {"subsampling": 0}),
    "rgb": ("RGB", {"keep_rgb": True}),
    "420-optimized": ("RGB", {"subsampling": 2, "optimize": True}),
    "420-rows": ("RGB", {"subsampling": 2, "restart_marker_rows": 1}),
    "444-blocks": ("RGB", {"subsampling": 0, "restart_marker_blocks": 3}),
    "gray-blocks": ("L", {"restart_marker_blocks": 1}),
    "gray-progressive": ("L", {"progressive": True}),
    "420-progressive": ("RGB", {"subsampling": 2, "progressive": True}),
    "422-progressive": ("RGB", {"subsampling": 1, "progressive": True}),
    "444-progressive": ("RGB", {"subsampling": 0, "progressive": True}),
    "rgb-progressive": ("RGB", {"keep_rgb": True, "progressive": True}),
    "420-progressive-rows": ("RGB", {"subsampling": 2, "progressive": True, "restart_marker_rows": 1}),
    "444-progressive-blocks": ("RGB", {"subsampling": 0, "progressive": True, "restart_marker_blocks": 3}),
}


def picture(source):
    """The first picture of a source."""
    graph, _, filters = source.partition(",")
    command = [*FFMPEG, "-f", "lavfi", "-i", graph, "-vf", filters or "null"]
    command += ["-frames:v", "1", "-pix_fmt", "rgb24", "-f", "image2pipe", "-c:v", "ppm", "-"]
    image = Image.open(BytesIO(subprocess.run(command, check=True, capture_output=True).stdout))
    # Threads that share it can't do this at the same time.
    image.load()
    return image


def make(folder, name, image):
    """The files that are made of an image."""
    for kind, (colors, options) in KINDS.items():
        for quality in QUALITIES:
            path = folder / f"{name}-{kind}-{quality}.jpg"
            image.convert(colors).save(path, "JPEG", quality=quality, **options)
            yield path
    for pixels in ("yuvj420p", "yuvj422p", "yuvj444p"):
        for step in (2, 31):
            path = folder / f"{name}-ffmpeg-{pixels}-{step}.jpg"
            command = [*FFMPEG, "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", "{}x{}".format(*image.size)]
            command += ["-i", "-", "-pix_fmt", pixels, "-q:v", str(step), "-f", "mjpeg", path]
            subprocess.run(command, check=True, input=image.tobytes())
            yield path


def check(path, said):
    """What is wrong with what was decoded of a file, if anything, and else its layout and how many samples it has and
    are off."""
    command = ["ffprobe", "-v", "error", "-show_entries", "stream=pix_fmt,width,height", "-of", "csv=p=0", path]
    seen = subprocess.run(command, capture_output=True, text=True).stdout.strip().split(",")
    if len(seen) != 3 or seen[2] not in LAYOUTS:
        return f"ffmpeg finds {seen}, and we {said}", None
    (width, height), pixels = map(int, seen[:2]), seen[2]
    layout, across, down = LAYOUTS[pixels]
    size = path.stat().st_size
    if said != f"{width} {height} {layout}, {size} of {size} bytes":
        return f"ffmpeg finds {seen}, and we {said}", None
    ours = numpy.fromfile(path.with_suffix(".raw"), numpy.uint8).astype(int)
    command = [*FFMPEG, "-i", path, "-f", "rawvideo", "-pix_fmt", pixels, "-"]
    data = subprocess.run(command, check=True, capture_output=True).stdout
    theirs = numpy.frombuffer(data, numpy.uint8).astype(int)
    if layout == "Rgb":
        # Theirs start with green.
        theirs = numpy.roll(theirs.reshape(3, -1), 1, axis=0).ravel()
    colors = -(-width // across) * -(-height // down) * 2 if layout != "Gray" else 0
    if len(ours) != width * height + colors:
        return f"{len(ours)} samples", None
    if len(theirs) != len(ours):
        return f"{len(ours)} samples and not {len(theirs)}", None
    off = [numpy.abs(ours - theirs)]
    if across == down == 1:
        image = Image.open(path)
        if layout == "Yuv444":
            image.draft("YCbCr", image.size)
        planes = numpy.asarray(image, int).reshape(height, width, -1)
        off.append(numpy.abs(ours - planes.transpose(2, 0, 1).ravel()))
    if worst := next((name for name, away in zip(("ffmpeg", "libjpeg"), off) if away.max() > 1), None):
        return f"{max(away.max() for away in off)} off from {worst}", None
    return None, (layout, len(ours), *(int(numpy.count_nonzero(away)) for away in off))


def main():
    # Pillow makes too little room for some files otherwise.
    ImageFile.MAXBLOCK = 1 << 24
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    command = ["cargo", "build", "--quiet", "--release", "--manifest-path", ROOT / "Cargo.toml"]
    command += ["--target-dir", ROOT / "target", "-p", "media-jpeg", "--example", "jpeg_to_raw"]
    subprocess.run(command, check=True)

    with ThreadPoolExecutor(16) as pool:
        names = [(f"{name}-{size}", source.format(size)) for name, source in SOURCES.items() for size in SIZES]
        # None of the sources can be this small.
        names.append(("test-1x1", "testsrc2=s=64x64:d=1,crop=1:1:exact=1"))
        jobs = [(name, pool.submit(picture, source)) for name, source in names]
        made = pool.map(lambda job: list(make(folder, job[0], job[1].result())), jobs)
        paths = [path for some in made for path in some]
        for number, file in enumerate(sys.argv[2:]):
            paths.append(folder / f"given-{number}.jpg")
            paths[-1].write_bytes(Path(file).read_bytes())
        command = [ROOT / "target/release/examples/jpeg_to_raw"]
        command += [side for path in paths for side in (path, path.with_suffix(".raw"))]
        lines = subprocess.run(command, check=True, capture_output=True, text=True).stdout.splitlines()
        said = [line.removeprefix(f"{path}: ") for path, line in zip(paths, lines, strict=True)]
        results = list(pool.map(check, paths, said))

    problems = 0
    groups = defaultdict(list)
    for path, (problem, numbers) in zip(paths, results):
        if problem:
            problems += 1
            print(f"{path.name}: {problem}")
        else:
            groups[numbers[0]].append(numbers[1:])
    print(f"{len(paths) - problems} of {len(paths)} files are right")
    for layout, numbers in groups.items():
        count, *off = map(sum, zip(*numbers))
        others = zip(("ffmpeg", "libjpeg"), off)
        print(f"{layout}, one off:", ", ".join(f"{away / count:.4%} from {name}" for name, away in others))
    sys.exit(bool(problems))


main()
