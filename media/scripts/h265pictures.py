#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av", "numpy"]
# ///
"""Compare HEVC visible samples against HM or FFmpeg through PyAV.

    cargo build --release -p media-h265 --example decode
    uv run media/scripts/h265pictures.py target/release/examples/decode --hm "$HM" --random 150
    uv run media/scripts/h265pictures.py target/release/examples/decode --hm "$HM" --random 150 --inter
    uv run media/scripts/h265pictures.py target/release/examples/decode --first FILE.hevc ...

Inputs are Annex B byte streams. Use --first for the first displayed picture
of a longer video. Use --inter to generate moving sequences with P and B
pictures. Generated streams are reproducible from their case number.
Pass the path to HM's TAppDecoder with high bit depth support for complete
streams. It handles mixed depths and 12-bit cases where FFmpeg can differ.
Both modes require at least one displayed picture and check the decoder exits.
"""

import argparse
import random
import subprocess
import tempfile
from concurrent.futures import ProcessPoolExecutor
from fractions import Fraction
from pathlib import Path

import av
import numpy as np
from av.codec.context import Flags

FORMATS = [layout + suffix for layout in ("yuv420p", "yuv422p", "yuv444p", "gray", "gbrp")
           for suffix in ("", "10le", "12le")]


def generate(path, seed, inter):
    """Vary depth, sampling, alignment, prediction, transform and filter tools."""
    rng = random.Random(seed)
    fmt = FORMATS[seed % len(FORMATS)]
    depth = 10 if "10" in fmt else 12 if "12" in fmt else 8
    width, height = rng.choice([(64, 64), (66, 130), (184, 98), (258, 214), (320, 192), (126, 78)])
    codec = av.CodecContext.create("libx265", "w")
    codec.time_base = Fraction(1, 25)
    codec.width, codec.height, codec.pix_fmt = width, height, fmt
    tools = ["log-level=error", "pools=1", "frame-threads=1", "info=0", "repeat-headers=1",
             f"ctu={rng.choice([32, 64])}", f"wpp={rng.randrange(2)}",
             f"tskip={rng.randrange(2)}", f"sao={rng.randrange(2)}",
             f"deblock={rng.randint(-4, 4)},{rng.randint(-4, 4)}",
             f"tu-intra-depth={rng.randint(1, 4)}", f"strong-intra-smoothing={rng.randrange(2)}"]
    if inter:
        # Include low delay, reordered output, open GOPs, unequal weights,
        # duplicate predictions, and the transition to a later keyframe.
        # Each group of formats has the same B depth. A complete cycle
        # exercises all 15 formats at every depth without coupling motion to them.
        b_frames = (seed // len(FORMATS)) % 5
        dx, dy = rng.randint(1, 6), rng.randint(-1, 1)
        circle = rng.randrange(3) == 2
        tools.extend([f"keyint={rng.choice([6, 9, 20])}", f"open-gop={rng.randrange(2)}",
                      "scenecut=0", "b-adapt=0", f"bframes={b_frames}", "rc-lookahead=8",
                      f"b-pyramid={rng.randrange(2)}", f"weightp={rng.randrange(2)}",
                      f"weightb={rng.randrange(2)}", f"ref={rng.randint(1, 6)}",
                      f"temporal-mvp={rng.randrange(2)}", f"tu-inter-depth={rng.randint(1, 4)}",
                      "rect=1", "amp=1", f"constrained-intra={rng.randrange(2)}",
                      f"aud={rng.randrange(2)}"])
    else:
        tools.append("keyint=1")
    if seed % 7 == 0:
        tools.append("lossless=1")
    if seed % 4 == 0:
        tools.append("scaling-list=default")
    codec.options = {"preset": "fast", "x265-params": ":".join(tools), "crf": str(rng.randrange(8, 46))}
    with path.open("xb") as out:
        for i in range(13 if inter else 4):
            frame = av.VideoFrame(width, height, fmt)
            frame.pts = i
            for c, plane in enumerate(frame.planes):
                y, x = np.indices((plane.height, plane.line_size // (2 if depth > 8 else 1)))
                if inter:
                    t = i if i != 7 else i - 1
                    a, b = x - dx * t, y + dy * t
                    edge = ((a % 40 < 17) ^ (b % 28 < 8)) * 91
                    base = 5 * a + 3 * b + 27 * c + (a // 17 * (b // 23)) % 47
                    values = (edge + base % 99 + t * 4) << (depth - 8)
                    if circle:
                        values += ((x - 4 * t) ** 2 + (y - 27) ** 2 < 15 ** 2) << (depth - 2)
                elif i == 0:
                    values = (x * 3 + y * 2 + c * 27 + 17 + 26 * ((x // 9) * (y // 7)) % 75) << (depth - 8)
                elif i == 1:
                    values = np.random.default_rng(3 * seed + c).integers(1 << depth, size=x.shape)
                elif i == 2:
                    values = np.full(x.shape, (1 << (depth - 1)) + c * 9)
                else:
                    values = ((x + 2 * y) % 47) * (1 << depth) // 46
                plane.update((values % (1 << depth)).astype("<u2" if depth > 8 else "u1").tobytes())
            for packet in codec.encode(frame):
                out.write(bytes(packet))
        for packet in codec.encode():
            out.write(bytes(packet))


def compare(decoder, path, first):
    """Read the Rust result one plane at a time, excluding PyAV line padding."""
    command = [decoder, *(["--first"] if first else []), path]
    count = 0
    with av.open(str(path), format="hevc") as file, tempfile.TemporaryFile() as errors:
        context = file.streams.video[0].codec_context
        context.flags |= Flags.unaligned
        context.options = {"err_detect": "explode"}
        with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=errors) as child:
            try:
                for frame in file.decode(video=0):
                    if frame.is_corrupt:
                        raise ValueError("reference picture is damaged")
                    for c, plane in enumerate(frame.planes):
                        size = 2 if frame.format.name.endswith("le") else 1
                        width = plane.width * size
                        data = memoryview(plane)
                        expected = b"".join(data[y * plane.line_size:][:width] for y in range(plane.height))
                        actual = child.stdout.read(len(expected))
                        if actual != expected:
                            offset = next((i for i, (a, b) in enumerate(zip(actual, expected)) if a != b), len(actual))
                            raise ValueError(f"picture {count}, plane {c}, byte {offset} differs or is missing")
                    count += 1
                    if first:
                        break
                if child.stdout.read(1):
                    raise ValueError("extra output after the last reference sample")
                if child.wait() != 0:
                    raise ValueError("Rust decoder failed")
                if count == 0:
                    raise ValueError("no reference pictures")
            except Exception as exc:
                if child.poll() is None:
                    child.kill()
                child.wait()
                errors.seek(0)
                message = errors.read(2048).decode(errors="replace").strip()
                raise ValueError(f"{exc} {message}".strip()) from exc
    return count


def compare_hm(decoder, path, hm):
    """HM writes all planes with one sample width even for unequal depths."""
    with tempfile.TemporaryDirectory() as folder:
        reference = Path(folder) / "reference.yuv"
        run = subprocess.run([hm, "-b", path, "-o", reference, "--SEIDecodedPictureHash=1"],
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        if run.returncode or not reference.is_file() or not reference.stat().st_size:
            raise ValueError(f"HM failed {run.stdout[-512:]!r}")
        with reference.open("rb") as expected, tempfile.TemporaryFile() as errors:
            with subprocess.Popen([decoder, path], stdout=subprocess.PIPE, stderr=errors) as child:
                try:
                    offset = 0
                    while data := expected.read(65536):
                        actual = child.stdout.read(len(data))
                        if data != actual:
                            index = next((i for i, (a, b) in enumerate(zip(actual, data)) if a != b), len(actual))
                            raise ValueError(f"missing or different byte at {offset + index}")
                        offset += len(data)
                    if child.stdout.read(1):
                        raise ValueError("extra output after the last HM sample")
                    status = child.wait()
                    errors.seek(0)
                    message = errors.read(2048).decode(errors="replace").strip()
                    if status or not message.endswith(" pictures"):
                        raise ValueError(f"decoder failed {message}")
                    count = int(message.split()[0])
                    if not count:
                        raise ValueError("no pictures")
                    return count
                finally:
                    if child.poll() is None:
                        child.kill()


def check(job):
    decoder, source, first, hm, inter = job

    def verify(path):
        return compare_hm(decoder, path, hm) if hm else compare(decoder, path, first)

    try:
        if isinstance(source, int):
            with tempfile.TemporaryDirectory() as folder:
                path = Path(folder) / f"{source}.hevc"
                generate(path, source, inter)
                return verify(path)
        return verify(source)
    except Exception as exc:
        raise ValueError(f"{source}: {exc}") from exc


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("decoder", type=Path)
    cli.add_argument("files", nargs="*", type=Path)
    reference = cli.add_mutually_exclusive_group()
    reference.add_argument("--hm", type=Path, help="check the entire stream against TAppDecoder")
    reference.add_argument("--first", action="store_true", help="check only the opening picture with FFmpeg")
    cli.add_argument("--inter", action="store_true", help="generate inter-coded sequences with --random")
    cli.add_argument("--random", type=int, default=0, metavar="COUNT")
    cli.add_argument("--seed", type=int, default=0)
    cli.add_argument("-j", type=int, default=4)
    args = cli.parse_intermixed_args()
    if args.seed < 0 or args.random < 0 or args.j < 1 or not (args.files or args.random):
        cli.error("supply files or a positive --random count, a nonnegative seed and at least one worker")
    if args.inter and not args.random:
        cli.error("--inter requires --random")
    sources = args.files + list(range(args.seed, args.seed + args.random))
    jobs = ((args.decoder.resolve(), source, args.first, args.hm, args.inter) for source in sources)
    with ProcessPoolExecutor(max_workers=args.j) as pool:
        count = sum(pool.map(check, jobs))
    print(f"{len(sources)} streams, {count} pictures matched")


if __name__ == "__main__":
    main()
