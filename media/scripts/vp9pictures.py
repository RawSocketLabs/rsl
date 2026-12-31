#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.10"
# dependencies = []
# ///
"""Check VP9 pictures byte for byte against libvpx, using synthetic clips or supplied videos.

    cargo build --release -p media-vp9 --example decode
    uv run --offline media/scripts/vp9pictures.py target/release/examples/decode --random 600
    uv run --offline media/scripts/vp9pictures.py --packet keys.vp9 480 229 173 118 416 372 497 23

The packet option writes up to eight generated keyframes with a VP9 superframe index, and
reports checksums of the decoded visible planes for the Rust tests. Only new files are written.
With file arguments the first displayed picture is checked. FFmpeg must have libvpx enabled.
"""

import argparse
import concurrent.futures
import random
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

FFMPEG = ["ffmpeg", "-hide_banner", "-nostdin", "-loglevel", "error", "-threads", "1", "-filter_threads", "1"]
FORMATS = [layout + suffix for layout in ["yuv420p", "yuv422p", "yuv440p", "yuv444p", "gbrp"]
           for suffix in ["", "10le", "12le"]]


def generate(path, seed):
    rng = random.Random(seed)
    fmt = FORMATS[seed % len(FORMATS)]
    width, height = rng.choice([(1, 1), (9, 9), (8, 17), (65, 67), (513, 131), (64, 63),
                                (135, 192), (257, 2), (181, 101), (rng.randint(1, 400), rng.randint(1, 300))])
    source = rng.choice(["testsrc", "testsrc2", "rgbtestsrc", "smptebars", "mandelbrot", "nullsrc"])
    initial = "320x240" if source == "mandelbrot" else f"{max(4, width)}x{max(4, height)}"
    filters = f"{source}=s={initial},format={fmt},scale={width}:{height},format={fmt}"
    if source == "nullsrc":
        filters += f",noise=alls={rng.randint(2, 99)}:all_seed={seed}"
    options = ["-tile-rows", str(rng.randrange(3)), "-tile-columns", str(rng.randrange(4)),
               "-sharpness", str(rng.randrange(8)), "-frame-parallel", str(seed % 2)]
    lossless = seed % 7 == 0
    if lossless:
        options += ["-lossless", "1"]
    if seed % 4 == 0:
        options += ["-aq-mode", str(rng.choice([1, 2]))]
    subprocess.run([*FFMPEG, "-f", "lavfi", "-i", filters, "-frames:v", "1", "-an", "-pix_fmt", fmt,
                    "-c:v", "libvpx-vp9", "-threads", "1", "-b:v", "0", "-crf", str(0 if lossless else rng.randrange(1, 64)),
                    "-speed", str(rng.choice([1, 3, 4, 5])), *options, "-f", "ivf", path], check=True)


def reference(path):
    samples = subprocess.check_output([*FFMPEG, "-c:v", "libvpx-vp9", "-i", path, "-map", "0:v:0",
                                       "-frames:v", "1", "-threads", "1", "-f", "rawvideo", "-"])
    if not samples:
        raise ValueError("libvpx did not display a picture")
    return samples


def packet(path, seeds):
    frames = []
    with tempfile.TemporaryDirectory() as work:
        for i, seed in enumerate(seeds):
            stream = Path(work) / f"{i}.ivf"
            generate(stream, seed)
            data = stream.read_bytes()
            if len(data) != 44 + struct.unpack_from("<I", data, 32)[0]:
                raise ValueError("expected exactly one packet")
            frames.append(data[44:])
            print(f"seed {seed} has CRC32 {zlib.crc32(reference(stream)):08x}")
    width = max(1, (max(map(len, frames)).bit_length() + 7) // 8)
    marker = bytes([0xc0 | (width - 1) << 3 | (len(frames) - 1)])
    index = b"".join(len(frame).to_bytes(width, "little") for frame in frames)
    with path.open("xb") as f:
        f.write(b"".join(frames) + marker + index + marker)


def check(program, case):
    try:
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / "video.ivf"
            if isinstance(case, int):
                generate(path, case)
            elif case.suffix == ".ivf":
                path = case.resolve()
            else:
                subprocess.run([*FFMPEG, "-i", case.resolve(), "-map", "0:v:0", "-c", "copy", "-copyinkf", path], check=True)
            actual = subprocess.run([program, "--first", path], capture_output=True)
            if actual.returncode:
                raise ValueError(actual.stderr.decode(errors="replace").strip())
            wanted = reference(path)
            if actual.stdout != wanted:
                first = next((i for i, (a, b) in enumerate(zip(actual.stdout, wanted)) if a != b),
                             min(len(actual.stdout), len(wanted)))
                raise ValueError(f"first difference at byte {first}, lengths {len(actual.stdout)} and {len(wanted)}")
        return 1
    except (ValueError, OSError, subprocess.CalledProcessError) as e:
        print(f"{case}: {e}", file=sys.stderr)
        return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--packet", type=Path)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--random", type=int, default=0)
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("inputs", nargs="+")
    args = parser.parse_intermixed_args()
    if args.packet:
        if len(args.inputs) > 8 or args.random:
            parser.error("--packet takes one to eight seed numbers")
        packet(args.packet, list(map(int, args.inputs)))
        return 0
    program, *files = map(Path, args.inputs)
    cases = files + list(range(args.seed, args.seed + args.random))
    if args.jobs < 1 or not cases or args.random < 0:
        parser.error("specify input files or --random COUNT and a positive number of jobs")
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        matches = sum(pool.map(lambda case: check(program.resolve(), case), cases))
    print(f"{matches}/{len(cases)} pictures matched")
    return int(matches != len(cases))


if __name__ == "__main__":
    sys.exit(main())
