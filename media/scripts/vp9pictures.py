#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.10"
# dependencies = []
# ///
"""Check VP9 pictures byte for byte against libvpx, using synthetic clips or supplied videos.

    cargo build --release -p media-vp9 --example decode
    uv run --offline media/scripts/vp9pictures.py target/release/examples/decode --random 600
    uv run --offline media/scripts/vp9pictures.py --packet keys.vp9 480 229 173 118 416 372 497 23
    cargo build --release -p media-vp9 --example headers
    uv run --offline media/scripts/vp9pictures.py target/release/examples/decode \\
        --checksums target/release/examples/headers "$DIR"/vp9?-2-??-*.{webm,ivf}

The packet option writes up to eight generated keyframes with a VP9 superframe index, and
reports checksums of the decoded visible planes for the Rust tests. Only new files are written.
The default checks every displayed picture against FFmpeg with libvpx enabled. Use --frames
to set the length of each generated video. With --checksums, pass files from the WebM libvpx
test set and keep the matching .md5 files beside them. Those digests describe the last
displayed layer of each packet. The headers example gives the byte count of every layer.
"""

import argparse
import concurrent.futures
import contextlib
import hashlib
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


def generate(path, seed, frames=1):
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
    if frames > 1 and (seed // len(FORMATS)) % 5 == 1:
        options += ["-error-resilient", "1"]
    subprocess.run([*FFMPEG, "-f", "lavfi", "-i", filters, "-frames:v", str(frames), "-an", "-pix_fmt", fmt,
                    "-c:v", "libvpx-vp9", "-threads", "1", "-b:v", "0", "-crf", str(0 if lossless else rng.randrange(1, 64)),
                    "-speed", str(rng.choice([1, 3, 4, 5])), *options, "-f", "ivf", path], check=True)


def reference(path):
    return [*FFMPEG, "-xerror", "-c:v", "libvpx-vp9", "-i", path, "-map", "0:v:0",
            "-fps_mode", "passthrough", "-noautoscale", "-threads", "1", "-f", "rawvideo", "-"]


@contextlib.contextmanager
def samples(command):
    """Check both exit codes even when the two streams produced equally many bytes."""
    with tempfile.TemporaryFile() as errors:
        with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=errors) as process:
            try:
                yield process.stdout
                if process.wait():
                    errors.seek(0)
                    raise ValueError(errors.read(2048).decode(errors="replace").strip() or "decoder failed")
            finally:
                if process.poll() is None:
                    process.kill()


def compare(actual, wanted):
    """Limit storage even for long, high resolution inputs."""
    offset = 0
    while True:
        left = actual.read(65536)
        right = wanted.read(65536)
        if left != right:
            i = next((i for i, (a, b) in enumerate(zip(left, right)) if a != b), min(len(left), len(right)))
            raise ValueError(f"first difference at byte {offset + i}")
        if not left:
            if not offset:
                raise ValueError("neither decoder displayed a picture")
            return
        offset += len(left)


def byte_count(header):
    width, height = map(int, header["size"].split("x"))
    sx, sy = {"Yuv420": (2, 2), "Yuv422": (2, 1), "Yuv440": (1, 2), "Yuv444": (1, 1)}[header["layout"]]
    chroma = ((width + sx - 1) // sx) * ((height + sy - 1) // sy)
    return (width * height + 2 * chroma) * (1 if int(header["bits"]) == 8 else 2)


def checksums(headers, path, original, actual):
    manifest = Path(str(original) + ".md5")
    expected = [line.split()[0] for line in manifest.read_text().splitlines() if line.strip()]
    descriptions = subprocess.check_output([headers, path], text=True)
    rows = [dict(s.split("=", 1) for s in line.split()) for line in descriptions.splitlines()]
    shown = [row for row in rows if row["shown"] == "1"]
    count = 0
    for i, header in enumerate(shown):
        digest = hashlib.md5(usedforsecurity=False)
        remaining = byte_count(header)
        while remaining:
            part = actual.read(min(65536, remaining))
            if not part:
                raise ValueError(f"incomplete picture {i + 1}")
            digest.update(part)
            remaining -= len(part)
        if i + 1 < len(shown) and header["packet"] == shown[i + 1]["packet"]:
            continue
        if count >= len(expected) or digest.hexdigest() != expected[count]:
            raise ValueError(f"digest mismatch for picture {i + 1} in packet {header['packet']}")
        count += 1
    if not count or count != len(expected) or actual.read(1):
        raise ValueError(f"expected {len(expected)} digests, matched {count}, check the output length")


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
            decoded = subprocess.check_output(reference(stream))
            if not decoded:
                raise ValueError("libvpx did not display a picture")
            print(f"seed {seed} has CRC32 {zlib.crc32(decoded):08x}")
    width = max(1, (max(map(len, frames)).bit_length() + 7) // 8)
    marker = bytes([0xc0 | (width - 1) << 3 | (len(frames) - 1)])
    index = b"".join(len(frame).to_bytes(width, "little") for frame in frames)
    with path.open("xb") as f:
        f.write(b"".join(frames) + marker + index + marker)


def check(program, case, args):
    try:
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / "video.ivf"
            if isinstance(case, int):
                generate(path, case, args.frames)
            elif case.suffix == ".ivf":
                path = case.resolve()
            else:
                subprocess.run([*FFMPEG, "-i", case.resolve(), "-map", "0:v:0", "-c", "copy", "-copyinkf", path], check=True)
            if args.checksums:
                with samples([program, path]) as actual:
                    checksums(args.checksums.resolve(), path, case, actual)
            else:
                source = path
                if not isinstance(case, int):
                    # libvpx shows only the last spatial layer of each packet. Giving it
                    # separate frames also checks the intermediate layers emitted by Rust.
                    source = Path(work) / "layers.ivf"
                    subprocess.run([*FFMPEG, "-i", path, "-map", "0:v:0", "-c", "copy", "-copyinkf",
                                    "-bsf:v", "vp9_superframe_split", source], check=True)
                with samples([program, path]) as actual, samples(reference(source)) as wanted:
                    compare(actual, wanted)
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
    parser.add_argument("--frames", type=int, default=9, help="pictures per generated clip")
    parser.add_argument("--checksums", type=Path, metavar="HEADERS", help="use WebM .md5 files and this headers example")
    parser.add_argument("inputs", nargs="+")
    args = parser.parse_intermixed_args()
    if args.checksums and (args.packet or args.random):
        parser.error("--checksums takes test files only")
    if args.frames < 1:
        parser.error("--frames must be positive")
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
        matches = sum(pool.map(lambda case: check(program.resolve(), case, args), cases))
    print(f"{matches}/{len(cases)} streams matched")
    return int(matches != len(cases))


if __name__ == "__main__":
    sys.exit(main())
