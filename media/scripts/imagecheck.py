#!/usr/bin/env -S uv run --quiet --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy", "pillow"]
# ///
"""Check what `rmedia thumbnail` makes of images against Pillow, LittleCMS and ImageMagick.

imagecheck.py <RMEDIA> <folder> [COUNT] [--seed <FIRST>]

Makes COUNT JPEG and PNG files, each with settings picked at random: size, gray or in color, 8 or 16 bits, a table of
colors, finer from scan to scan, turned or mirrored in any of the eight ways of Exif, and with the color profile of
sRGB, Display P3 or Adobe RGB, or none. Of each it asks for a new image of the same size or a smaller one. Then

- Pillow has to turn it the same way, and ImageMagick too for every tenth,
- LittleCMS, which is in Pillow, has to find the same colors if nothing is made smaller,
- numpy has to find the same colors for a smaller one, by the mean of the light that falls on each new pixel.

Some PNG files are transparent in places. Then the new one has to be, too, where the light of each pixel counts as much
as it is opaque. Or a JPEG file is asked for, which has to have white behind it. As its colors have half the size, only
how bright it is gets compared.

No sample may be off by more than 2 of 255, and by 1 in transparent images. On white it may be 3, as the new file is JPEG,
which rounds again. Decoders of JPEG may round differently, so there each sample of the file may also be off by 2 before
its colors are converted, which can make a dark color of Display P3 differ by far more after it. Adobe RGB is not known
in full, so only the size is compared there, and `rmedia` has to say so.

It makes no damaged images, and no transparent ones with 16 bits, with a single transparent color or in Adobe RGB. Those
are left to the tests of `media`.
"""

from argparse import ArgumentParser
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from io import BytesIO
from pathlib import Path
import random
import struct
import subprocess

from PIL import Image, ImageCms, ImageFile, ImageOps
import numpy as np

# Pillow can't write small files of the best quality otherwise.
ImageFile.MAXBLOCK = 1 << 24

# Where red, green and blue are (x and y), all with the white of D65.
PLACES = {
    "srgb": [(0.640, 0.330), (0.300, 0.600), (0.150, 0.060)],
    "p3": [(0.680, 0.320), (0.265, 0.690), (0.150, 0.060)],
    "adobe": [(0.640, 0.330), (0.210, 0.710), (0.150, 0.060)],
}
WHITE = (0.3127, 0.3290)

# The white that profiles use, and the way from any other to it (ICC.1:2022, annex E).
D50 = np.array([0.9642, 1.0, 0.8249])
BRADFORD = np.array([[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]])


def light(places):
    """What turns red, green and blue into X, Y and Z."""
    column = lambda x, y: np.array([x / y, 1, (1 - x - y) / y])
    columns = np.array([column(*place) for place in places]).T
    return columns * np.linalg.solve(columns, column(*WHITE))


def profile(name):
    """A profile with these colors, as most programs write them."""
    white = light(PLACES[name]).sum(axis=1)
    adapt = np.linalg.solve(BRADFORD, np.diag((BRADFORD @ D50) / (BRADFORD @ white)) @ BRADFORD)
    fixed = lambda numbers: b"".join(struct.pack(">i", round(number * 65536)) for number in numbers)
    if name == "adobe":
        curve = b"curv" + struct.pack(">IIH", 0, 1, round(256 * 563 / 256)) + bytes(2)
    else:
        curve = b"para" + bytes(4) + struct.pack(">HH", 3, 0) + fixed([2.4, 1 / 1.055, 0.055 / 1.055, 1 / 12.92, 0.04045])
    place = lambda numbers: b"XYZ " + bytes(4) + fixed(numbers)
    tags = [(b"wtpt", place(D50)), (b"cprt", b"mluc" + bytes(4) + struct.pack(">II", 0, 12)), (b"desc", b"mluc" + bytes(4) + struct.pack(">II", 0, 12))]
    tags += [(color + b"XYZ", place(column)) for color, column in zip((b"r", b"g", b"b"), (adapt @ light(PLACES[name])).T)]
    tags += [(color + b"TRC", curve) for color in (b"r", b"g", b"b")]
    table, data = struct.pack(">I", len(tags)), b""
    for tag, content in tags:
        table += tag + struct.pack(">II", 132 + 12 * len(tags) + len(data), len(content))
        data += content + bytes(-len(content) % 4)
    header = bytes(4) + bytes(4) + bytes([4, 0x30, 0, 0]) + b"mntrRGB XYZ " + bytes(12) + b"acsp" + bytes(28)
    header += fixed(D50) + bytes(48)
    whole = header + table + data
    return struct.pack(">I", len(whole)) + whole[4:]


PROFILES = {name: profile(name) for name in PLACES}


def linear(value):
    return np.where(value <= 0.04045, value / 12.92, ((value + 0.055) / 1.055) ** 2.4)


def coded(value):
    value = np.clip(value, 0, 1)
    return np.where(value <= 0.0031308, value * 12.92, 1.055 * value ** (1 / 2.4) - 0.055)


def shares(old, new):
    """How much of each new pixel comes from each old one."""
    edges = np.arange(new + 1) * old / new
    start = np.maximum(edges[:-1, None], np.arange(old))
    end = np.minimum(edges[1:, None], np.arange(1, old + 1))
    return np.maximum(end - start, 0) * new / old


def smaller(samples, size, name, off):
    """The least and the most that `samples` can become as sRGB in a size of (width, height).

    They are from 0 to 1 in the colors of `name`, and each may be wrong by `off`.
    """
    rows, columns = shares(samples.shape[0], size[1]), shares(samples.shape[1], size[0])
    mean = lambda values: np.einsum("yj,xi,jic->yxc", rows, columns, linear(np.clip(values, 0, 1)))
    least, most = mean(samples - off), mean(samples + off)
    if samples.shape[2] == 3 and name != "srgb":
        convert = np.linalg.solve(light(PLACES["srgb"]), light(PLACES[name])).T
        more, less = np.maximum(convert, 0), np.minimum(convert, 0)
        least, most = least @ more + most @ less, most @ more + least @ less
    return 255 * coded(least), 255 * coded(most)


def laid(samples, alpha, size, name, is_white):
    """What `samples` that are as opaque as `alpha` says become in a size of (width, height), and how opaque they are.

    With `is_white` it is what they become with white behind them.
    """
    rows, columns = shares(samples.shape[0], size[1]), shares(samples.shape[1], size[0])
    mean = lambda values: np.einsum("yj,xi,jic->yxc", rows, columns, values)
    opaque = mean(alpha)
    seen = mean(linear(samples) * alpha)
    if not is_white:
        seen = np.divide(seen, opaque, out=np.zeros_like(seen), where=opaque > 1e-9)
    if samples.shape[2] == 3 and name != "srgb":
        seen = seen @ np.linalg.solve(light(PLACES["srgb"]), light(PLACES[name])).T
    if is_white:
        seen = seen + 1 - opaque
    return 255 * coded(seen), 255 * opaque


def picture(pick, size, is_gray):
    """Something with smooth parts, edges and all shades."""
    width, height = size
    x, y = np.meshgrid(np.arange(width) / width, np.arange(height) / height)
    planes = []
    for _ in range(1 if is_gray else 3):
        a, b, c = (pick.uniform(-3, 3) for _ in range(3))
        planes.append(0.5 + 0.5 * np.sin(a * x + b * y + c) * (1 if pick.random() < 0.5 else np.where(x > y, 1, 0.3)))
    return np.stack(planes, axis=2)


def check(rmedia, folder, seed):
    pick = random.Random(seed)
    size = (pick.randint(1, 120), pick.randint(1, 90))
    kind = pick.choice(["jpg", "png"])
    is_gray = pick.random() < 0.25
    name = pick.choice(["none", "none", "srgb", "p3", "p3", "adobe"])
    if is_gray and name != "none":
        name = "none"
    way = pick.choice([None, *range(1, 9)])
    samples = picture(pick, size, is_gray)
    is_clear = kind == "png" and name != "adobe" and pick.random() < 0.4
    is_deep = kind == "png" and is_gray and not is_clear and pick.random() < 0.5
    if is_clear:
        # From wholly transparent to wholly opaque, with some of both.
        alpha = np.clip(picture(pick, size, True) * 1.6 - 0.3, 0, 1)
        image = Image.fromarray(np.round(np.concatenate([samples, alpha], axis=2) * 255).astype(np.uint8))
        if not is_gray and pick.random() < 0.3:
            image = image.quantize(pick.choice([2, 16, 200]), method=Image.Quantize.FASTOCTREE)
    elif is_deep:
        image = Image.fromarray(np.round(samples[:, :, 0] * 65535).astype(np.uint16))
    else:
        image = Image.fromarray(np.round(samples * 255).astype(np.uint8).squeeze(axis=2) if is_gray else np.round(samples * 255).astype(np.uint8))
        if kind == "png" and not is_gray and pick.random() < 0.3:
            image = image.quantize(pick.choice([2, 16, 200]))
    options = {}
    if way is not None:
        exif = Image.Exif()
        exif[0x010F], exif[0x0112] = "maker", way
        options["exif"] = exif.tobytes()
    if name != "none":
        options["icc_profile"] = PROFILES[name]
    if kind == "jpg":
        options |= {"quality": pick.choice([60, 90, 100]), "progressive": pick.random() < 0.5, "subsampling": 0}
    is_white = is_clear and pick.random() < 0.4
    source, new = folder / f"{seed}.{kind}", folder / f"{seed}.new.{'jpg' if is_white else 'png'}"
    image.save(source, **options)

    # What it has to be, in the size that it is shown in.
    with Image.open(source) as image:
        image.load()
        turned = ImageOps.exif_transpose(image)
    if seed % 10 == 0 and not is_deep and not is_clear:
        command = ["magick", source, "-auto-orient", "-strip", folder / f"{seed}.magick.png"]
        subprocess.run(command, check=True, capture_output=True)
        with Image.open(folder / f"{seed}.magick.png") as other:
            if other.size != turned.size:
                return f"{seed}: ImageMagick makes it {other.size}, Pillow {turned.size}"
            mode = "L" if is_gray else "RGB"
            off = np.abs(np.asarray(other.convert(mode), int) - np.asarray(turned.convert(mode), int)).max()
            if off > 2:
                return f"{seed}: ImageMagick turns it another way than Pillow"
    shown = turned.size
    limits, command = (None, None), [rmedia, "thumbnail", source, new]
    if pick.random() < 0.7:
        limits = pick.choice([(pick.randint(1, 130), None), (None, pick.randint(1, 100)), (pick.randint(1, 130), pick.randint(1, 100))])
    for option, limit in zip(("--width", "--height"), limits):
        if limit is not None:
            command += [option, str(limit)]
    if is_white:
        command += ["--quality", "100"]
    done = subprocess.run(command, capture_output=True, text=True)
    if done.returncode != 0:
        return f"{seed}: {done.stderr.strip()}"
    is_unknown = "colors assumed: what the image says" in done.stdout
    if is_unknown != (name == "adobe") or "damaged" in done.stdout:
        return f"{seed}: {name}, and it says {done.stdout.strip()}"
    if is_clear:
        values = np.asarray(turned.convert("LA" if is_gray else "RGBA"), float) / 255
        values, alpha = values[:, :, :-1], values[:, :, -1:]
        is_clear = alpha.min() < 1
    if ("on white" in done.stdout) != (is_white and is_clear):
        return f"{seed}: it says {done.stdout.strip()}"
    with Image.open(new) as image:
        if is_white:
            # Only the plane that says how bright it is.
            image.draft("L", image.size)
        image.load()
        found = image
    scale = min([1.0] + [limit / side for limit, side in zip(limits, shown) if limit is not None])
    expected = [max(1, int(side * scale + 0.5)) for side in shown]
    if any(abs(a - b) > (scale < 1) for a, b in zip(found.size, expected)) or any(limit and side > limit for side, limit in zip(found.size, limits)):
        return f"{seed}: {found.size} for {expected}"
    if name == "adobe":
        return "size"

    if is_clear or is_white:
        colors, opaque = laid(values, alpha, found.size, "srgb" if name == "none" else name, is_white)
        pixels = np.asarray(found, float)
        if is_white:
            bright = colors if is_gray else colors @ np.array([[0.299], [0.587], [0.114]])
            off = np.abs(bright[:, :, 0] - pixels).max()
            return "same on white" if off <= 3 else f"{seed}: off by {off:.1f} on white: {size} {name} {way}"
        if pixels.shape != (*colors.shape[:2], colors.shape[2] + 1):
            return f"{seed}: {found.mode} for a transparent one"
        off = max(np.abs(pixels[:, :, :-1] - colors).max(), np.abs(pixels[:, :, -1:] - opaque).max())
        return "same and transparent" if off <= 1 else f"{seed}: off by {off:.1f}: {size} {name} {way} to {found.size}"
    if is_deep:
        values = np.asarray(turned, float)[:, :, None] / 65535
    else:
        values = np.asarray(turned.convert("L" if is_gray else "RGB"), float) / 255
        values = values[:, :, None] if is_gray else values
    results = {"numpy": smaller(values, found.size, "srgb" if name == "none" else name, 2 / 255 if kind == "jpg" else 0)}
    if name == "p3" and kind == "png" and found.size == shown:
        profiles = [ImageCms.ImageCmsProfile(BytesIO(PROFILES[name])) for name in ("p3", "srgb")]
        intent = ImageCms.Intent.RELATIVE_COLORIMETRIC
        same = np.asarray(ImageCms.profileToProfile(turned.convert("RGB"), *profiles, renderingIntent=intent), float)
        results["LittleCMS"] = (same, same)
    pixels = np.asarray(found, float)
    pixels = pixels[:, :, None] if is_gray else pixels
    for who, (least, most) in results.items():
        if pixels.shape != least.shape:
            return f"{seed}: {found.mode} for {least.shape[2]} colors"
        off = np.maximum(least - pixels, pixels - most).max()
        if not off <= 2:
            return f"{seed}: off by {off:.1f} from {who}: {kind} {size} {name} {way} to {found.size}"
    return "same" if len(results) == 1 else "same as LittleCMS"


def main():
    parser = ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("rmedia", type=Path)
    parser.add_argument("folder", type=Path)
    parser.add_argument("count", type=int, nargs="?", default=1000)
    parser.add_argument("--seed", type=int, default=1)
    options = parser.parse_args()
    options.folder.mkdir()
    rmedia = options.rmedia.resolve()
    with ThreadPoolExecutor(12) as pool:
        seeds = range(options.seed, options.seed + options.count)
        results = list(pool.map(lambda seed: check(rmedia, options.folder, seed), seeds))
    right = Counter(result for result in results if ":" not in result)
    wrong = [result for result in results if ":" in result]
    print("\n".join(wrong[:20]))
    print(", ".join(f"{count} {what}" for what, count in right.items()), f"and {len(wrong)} wrong of {len(results)}")
    raise SystemExit(1 if wrong else 0)


if __name__ == "__main__":
    main()
