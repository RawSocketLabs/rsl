#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av", "numpy"]
# ///
"""Check media-h264's encoder and measure its output on generated pictures.

First build the encode and decode examples of media-h264 in release mode.
Run with the directory containing them, and optionally --count N, --seed S, --key-interval K,
--openh264 (requires ffmpeg with libopenh264) and --quality (requires a PyAV
build with libx264). A reference run must yield every picture, in order,
with its visible dimensions, the signalled rate and exactly the Rust pixels.
The quality run prints actual Annex B rates and luma PSNR at several QPs.
Use --quality-clip FILE to measure the first 60 decoded 8-bit 4:2:0 pictures
of a local clip at 30 fps instead of generating them.
"""

from argparse import ArgumentParser
from fractions import Fraction
from itertools import islice
from math import inf, log10
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory

import av
import numpy as np


def pictures(width, height, count, seed):
    """Flat colors, ramps, moving edges, checkerboards and independent noise."""
    rng = np.random.default_rng(seed)
    frames = []
    for i in range(count):
        planes = []
        for plane in range(3):
            step = 1 if plane == 0 else 2
            w, h = width // step, height // step
            y, x = np.ogrid[:h, :w]
            match (seed + i) % 7:
                case 0:
                    values = np.full((h, w), (16, 128, 235)[plane])
                case 1:
                    values = 255 * ((x + y + i) % 2)
                case 2:
                    values = (3 * x + 2 * y + 113 * plane + i) % 256
                case 3:
                    values = np.where((x - i) ** 2 + (y - h // 2) ** 2 < (w // 3) ** 2, 235, 16)
                case 4:
                    values = np.where((x // 16 + y // 16 + plane) % 2, 255, 0)
                case 5:
                    values = rng.integers(0, 256, (h, w), dtype=np.uint8)
                case _:
                    values = rng.integers(0, 2, (h, w), dtype=np.uint8) * 255
            planes.append(values.astype(np.uint8).tobytes())
        frames.append(b"".join(planes))
    return frames


def rust(examples, frames, width, height, rate, qp, interval):
    result = run(
        [examples / "encode", str(width), str(height), str(rate.numerator), str(rate.denominator), str(qp), str(interval)],
        input=b"".join(frames),
        capture_output=True,
    )
    if result.returncode or result.stderr or not result.stdout:
        raise ValueError(f"encoder exited {result.returncode}: {result.stderr[:300]!r}")
    return result.stdout


def reference(stream, width, height, rate, count, interval):
    decoder = av.CodecContext.create("h264", "r")
    decoder.thread_count = 1
    frames = []
    for packet in decoder.parse(stream) + decoder.parse(b"") + [None]:
        for frame in decoder.decode(packet):
            if frame.is_corrupt or (frame.width, frame.height) != (width, height):
                raise ValueError(f"bad reference picture {len(frames)}: {frame}")
            if frame.key_frame != (len(frames) % interval == 0):
                raise ValueError(f"unexpected keyframe flag for picture {len(frames)}")
            frames.append(frame.to_ndarray(format="yuv420p").tobytes())
    if not frames or len(frames) != count or decoder.framerate != rate:
        raise ValueError(f"expected {count} pictures at {rate}, got {len(frames)} at {decoder.framerate}")
    return frames


def compare(label, got, wanted):
    if got != wanted:
        index = next((i for i, (a, b) in enumerate(zip(got, wanted)) if a != b), min(len(got), len(wanted)))
        raise ValueError(f"{label}: mismatch at byte {index}, {len(got)} bytes against {len(wanted)}")


def check(args, seed, temp):
    rng = np.random.default_rng(seed)
    width = 2 * int(rng.integers(1, 100))
    height = 2 * int(rng.integers(1, 80))
    count = int(rng.integers(1, 9))
    rate = [Fraction(24), Fraction(25), Fraction(30_000, 1001), Fraction(60)][seed % 4]
    qp = seed % 52
    frames = pictures(width, height, count, seed)
    return check_frames(args, temp, frames, width, height, rate, qp)


def check_frames(args, temp, frames, width, height, rate, qp):
    count = len(frames)
    stream = rust(args.examples, frames, width, height, rate, qp, args.key_interval)
    clip = temp / "clip.h264"
    raw = temp / "decoded.yuv"
    clip.write_bytes(stream)
    wanted = b"".join(reference(stream, width, height, rate, count, args.key_interval))
    result = run([args.examples / "decode", clip, raw], capture_output=True)
    if result.returncode or result.stderr or result.stdout.strip() != f"{count} pictures".encode():
        raise ValueError(f"Rust decode failed: {result.stdout!r} {result.stderr[:300]!r}")
    compare("Rust", raw.read_bytes(), wanted)
    if args.openh264:
        result = run(
            ["ffmpeg", "-v", "error", "-xerror", "-c:v", "libopenh264", "-f", "h264", "-i", "pipe:0",
             "-fps_mode", "passthrough", "-threads", "1", "-f", "rawvideo", "pipe:1"],
            input=stream,
            capture_output=True,
        )
        if result.returncode or result.stderr:
            raise ValueError(f"OpenH264 exited {result.returncode}: {result.stderr[:300]!r}")
        compare("OpenH264", result.stdout, wanted)
    return count, len(wanted)


def x264(frames, w, h, rate, qp, interval):
    codec = av.CodecContext.create("libx264", "w")
    codec.width, codec.height = w, h
    codec.pix_fmt = "yuv420p"
    codec.time_base, codec.framerate = 1 / rate, rate
    codec.thread_count = 1
    codec.options = {
        "profile": "baseline", "preset": "medium", "qp": str(qp),
        "x264-params": f"keyint={interval}:bframes=0:ref=1:ipratio=1:scenecut=0",
    }
    codec.open()
    if codec.options:
        raise ValueError(f"x264 did not consume {codec.options}")
    packets = []
    for pts, raw in enumerate(frames):
        planes = np.frombuffer(raw, np.uint8).reshape((h * 3 // 2, w))
        frame = av.VideoFrame.from_ndarray(planes, format="yuv420p")
        frame.pts = pts
        packets.extend(codec.encode(frame))
    packets.extend(codec.encode(None))
    return b"".join(map(bytes, packets))


def motion(w, h, count):
    """A scrolling background behind a moving square, with an independent color gradient."""
    y, x = np.ogrid[:h, :w]
    t, s = np.ogrid[: h // 2, : w // 2]
    background = ((x + 2 * y) // 4 + 36 * ((x // 18 + y // 20) % 2)) % 180 + 16
    frames = []
    for i in range(count):
        luma = np.roll(background, -i, axis=1)
        luma[32 + i : 80 + i, 32 + 3 * i : 80 + 3 * i] = 230
        cb = (s + t + i) % 160 + 46
        cr = (s - t - i) % 96 + 80
        frames.append(b"".join(p.astype(np.uint8).tobytes() for p in [luma, cb, cr]))
    return frames


def quality(examples, interval, clip):
    w, h, count, rate = 320, 180, 60, Fraction(30)
    if clip is None:
        frames = motion(w, h, count)
    else:
        frames = []
        with av.open(str(clip)) as source:
            for frame in islice(source.decode(video=0), count):
                if not frames:
                    w, h = frame.width, frame.height
                if (frame.width, frame.height) != (w, h) or frame.format.name != "yuv420p" or frame.is_corrupt:
                    raise ValueError(f"expected undamaged 8-bit 4:2:0 at {w}x{h}, got {frame}")
                frames.append(frame.to_ndarray().tobytes())
        if len(frames) != count:
            raise ValueError(f"expected {count} input pictures, got {len(frames)}")
    print("encoder,requested_qp,kbit_per_second,luma_psnr_db")
    for qp in [18, 26, 34, 42]:
        for name, stream in [
            ("media-h264", rust(examples, frames, w, h, rate, qp, interval)),
            ("x264", x264(frames, w, h, rate, qp, interval)),
        ]:
            decoded = reference(stream, w, h, rate, count, interval)
            def luma(data):
                return np.frombuffer(data, np.uint8, count=w * h).astype(np.float64)
            mse = np.mean([np.mean((luma(a) - luma(b)) ** 2) for a, b in zip(frames, decoded, strict=True)])
            psnr = 10 * log10(255**2 / mse) if mse else inf
            kbps = float(8 * len(stream) * rate / count / 1000)
            print(f"{name},{qp},{kbps:.2f},{psnr:.2f}")


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("examples", type=Path)
    parser.add_argument("--count", type=int, default=52)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--key-interval", type=int, default=1)
    parser.add_argument("--openh264", action="store_true")
    parser.add_argument("--quality", action="store_true")
    parser.add_argument("--quality-clip", type=Path)
    args = parser.parse_args()
    if args.count < 1 or args.seed < 0:
        parser.error("give a positive count and nonnegative seed")
    if not 1 <= args.key_interval <= 2**30:
        parser.error("give a key interval from 1 to 2**30")
    total = samples = 0
    with TemporaryDirectory() as temp:
        # Without the range check in 8.5.12.2, the inverse transform can
        # reach 32768 here. A 16-bit decoder then shows black for white.
        pattern = ("0110", "1010", "1110", "0000")
        luma = bytes(255 * int(pattern[y % 4][x % 4]) if x >= 16 else 0
                     for y in range(16) for x in range(32))
        check_frames(args, Path(temp), [luma + bytes([128]) * 256], 32, 16, Fraction(1), 51)
        if args.key_interval > 1:
            # Exercise long skip runs, several frame_num wraps and changes of motion.
            check_frames(args, Path(temp), [bytes([128]) * 2304] * 65, 48, 32, Fraction(30), 22)
            check_frames(args, Path(temp), motion(320, 180, 100), 320, 180, Fraction(30), 26)
        for seed in range(args.seed, args.seed + args.count):
            try:
                count, size = check(args, seed, Path(temp))
            except Exception as error:
                raise RuntimeError(f"reproduce with --key-interval {args.key_interval} --seed {seed} --count 1") from error
            total += count
            samples += size
    print(f"{args.count} streams, {total} pictures, {samples} samples matched")
    if args.quality or args.quality_clip:
        quality(args.examples, args.key_interval, args.quality_clip)


if __name__ == "__main__":
    main()
