#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av", "numpy"]
# ///
"""Verify the AV1 encoder with dav1d and optionally libaom.

Build media-av1's av1_encode and decode examples in release mode. Pass
the examples directory as the first argument. PyAV must include dav1d.
--aom adds the system ffmpeg with libaom-av1. --quality compares rates
and decoded luma PSNR with PyAV's SVT-AV1 over 60 pictures at 30 fps.
Use --quality-clip FILE to supply those pictures from a local movie.
"""

from argparse import ArgumentParser
from fractions import Fraction
from io import BytesIO
from itertools import islice
from math import inf, log10
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory

import av
import numpy as np

import av1check
from h264encode import compare, motion


def visible(frame, w, h):
    """Read only visible samples, including the extra chroma row or column on odd sizes."""
    if (frame.width, frame.height) != (w, h) or frame.format.name != "yuv420p" or frame.is_corrupt:
        raise ValueError(f"expected intact 8-bit 4:2:0 at {w}x{h}, got {frame}")
    return b"".join(
        np.frombuffer(p, np.uint8).reshape(p.height, p.line_size)[:, :p.width].tobytes()
        for p in frame.planes
    )


def reference(stream, w, h, count, interval):
    with av.open(BytesIO(stream), format="obu") as clip:
        track = clip.streams.video[0]
        if track.codec_context.name != "libdav1d":
            raise ValueError(f"expected dav1d, PyAV chose {track.codec_context.name}")
        track.codec_context.thread_count = 1
        frames = []
        for i, frame in enumerate(clip.decode(track)):
            if frame.key_frame != (i % interval == 0):
                raise ValueError(f"unexpected keyframe flag for picture {i}")
            frames.append(visible(frame, w, h))
        if len(frames) != count:
            raise ValueError(f"expected {count} pictures, got {len(frames)}")
        return frames


def output(command, data=b""):
    result = run(command, input=data, capture_output=True)
    if result.returncode or result.stderr or not result.stdout:
        raise ValueError(f"{command[0]} exited {result.returncode}: {result.stderr[:400]!r}")
    return result.stdout


def rust(examples, frames, w, h, index, interval):
    stream = output([examples / "av1_encode", str(w), str(h), str(index), str(interval)], b"".join(frames))

    check_indices(stream, index, len(frames))
    return stream


def check_indices(stream, index, count):
    # Check the bitstream even in quality runs. Decoders can all agree
    # with each other when an encoder silently ignores the requested index.
    model = av1check.Model()
    indices = []
    for kind, layer, body, _ in av1check.units(stream):
        # The model only reads headers. Avoid expanding a whole tile into a bit string.
        reader = av1check.Reader(av1check.Given(body[:4096]))
        model.unit(reader, kind, layer)
        indices.extend(value for _, name, _, value in reader.log if name == "base_q_idx")
    if indices != [index] * count:
        raise ValueError(f"expected {count} pictures at index {index}, got {indices}")


def check(args, path, frames, w, h, index):
    stream = rust(args.examples, frames, w, h, index, args.key_interval)
    decoded = reference(stream, w, h, len(frames), args.key_interval)
    wanted = b"".join(decoded)
    if index == 0:
        compare("lossless input", wanted, b"".join(frames))
    path.write_bytes(stream)
    compare("Rust", output([args.examples / "decode", path, "-"]), wanted)
    if args.aom:
        samples = output(
            ["ffmpeg", "-v", "error", "-xerror", "-threads", "1", "-c:v", "libaom-av1",
             "-f", "obu", "-i", "-", "-fps_mode", "passthrough", "-threads", "1",
             "-f", "rawvideo", "-"],
            stream,
        )
        compare("libaom", samples, wanted)
    return len(wanted)


def generated(seed):
    """Repeat pictures, alternate flat fields, add noise, then pan across the texture."""
    rng = np.random.default_rng(seed)
    w = int(rng.integers(1, 198))
    h = int(rng.integers(1, 152))
    size = w * h + 2 * ((w + 1) // 2) * ((h + 1) // 2)
    flat = bytes([128]) * size
    edge = bytes(w * h) + bytes([255]) * (size - w * h)
    data = rng.integers(0, 256, size, dtype=np.uint8)
    noise = data.tobytes()
    y = data[:w * h].reshape(h, w)
    shifted = np.roll(y, (seed % 17 - 8, seed % 33 - 16), axis=(0, 1))
    pan = shifted.tobytes() + noise[w * h:]
    return [flat, flat, edge, noise, pan, pan, noise], w, h, seed % 256


def svt(frames, w, h, crf, interval):
    codec = av.CodecContext.create("libsvtav1", "w")
    codec.width, codec.height = w, h
    codec.pix_fmt = "yuv420p"
    codec.time_base, codec.framerate = Fraction(1, 30), Fraction(30)
    codec.gop_size = interval
    codec.options = {"preset": "6", "crf": str(crf), "svtav1-params": "lp=1:tune=1"}
    codec.open()
    if codec.options:
        raise ValueError(f"SVT-AV1 did not consume {codec.options}")
    packets = []
    for pts, raw in enumerate(frames):
        samples = np.frombuffer(raw, np.uint8).reshape((h * 3 // 2, w))
        frame = av.VideoFrame.from_ndarray(samples, format="yuv420p")
        frame.pts = pts
        packets.extend(codec.encode(frame))
    packets.extend(codec.encode(None))
    return b"".join(map(bytes, packets))


def quality(args):
    w, h, count = 320, 180, 60
    if args.quality_clip is None:
        frames = motion(w, h, count)
    else:
        frames = []
        with av.open(str(args.quality_clip)) as clip:
            for frame in islice(clip.decode(video=0), count):
                if not frames:
                    w, h = frame.width, frame.height
                    if max(w, h) > 4096 or ((w + 63) // 64) * ((h + 63) // 64) > 64 * 36:
                        raise ValueError(f"{w}x{h} exceeds the Rust encoder's size limit")
                    if w % 2 or h % 2 or min(w, h) < 64:
                        raise ValueError("use even dimensions of at least 64 for SVT-AV1")
                frames.append(visible(frame, w, h))
        if len(frames) != count:
            raise ValueError(f"expected {count} input pictures, got {len(frames)}")

    def luma(picture):
        return np.frombuffer(picture, np.uint8, count=w * h).astype(np.float64)

    def measure(name, control, stream):
        decoded = reference(stream, w, h, count, args.key_interval)
        error = [np.mean((luma(a) - luma(b)) ** 2) for a, b in zip(frames, decoded, strict=True)]
        mse = np.mean(error)
        psnr = 10 * log10(255 ** 2 / mse) if mse else inf
        rate = 8 * len(stream) * 30 / count / 1000
        print(f"{name},{control},{rate:.2f},{psnr:.2f}")

    print("encoder,control,kbit_per_second,luma_psnr_db")
    for index in (60, 90, 120, 150, 180):
        measure("media-av1", f"index {index}", rust(args.examples, frames, w, h, index, args.key_interval))
    for crf in (16, 22, 28, 34, 40):
        measure("SVT-AV1", f"CRF {crf}", svt(frames, w, h, crf, args.key_interval))


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("examples", type=Path)
    parser.add_argument("--count", type=int, default=256)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--key-interval", type=int, default=60)
    parser.add_argument("--aom", action="store_true")
    parser.add_argument("--quality", action="store_true")
    parser.add_argument("--quality-clip", type=Path)
    args = parser.parse_args()
    args.examples = args.examples.resolve()
    if args.count < 1 or args.seed < 0:
        parser.error("give a positive count and nonnegative seed")
    if not 1 <= args.key_interval < 2**31:
        parser.error("give a positive key interval below 2**31")
    total = samples = 0
    with TemporaryDirectory() as directory:
        path = Path(directory) / "clip.obu"
        for seed in range(args.seed, args.seed + args.count):
            try:
                frames, w, h, index = generated(seed)
                samples += check(args, path, frames, w, h, index)
                total += len(frames)
            except Exception as error:
                raise RuntimeError(
                    f"failed at --key-interval {args.key_interval} --seed {seed} --count 1"
                    + (" --aom" if args.aom else "")
                ) from error
        extra = [
            ([bytes([0, 128, 255])] * 2, 1, 1, 0),
            (motion(320, 180, 75), 320, 180, 90),
            (motion(4034, 130, 4), 4034, 130, 0),
        ]
        for frames, w, h, index in extra:
            samples += check(args, path, frames, w, h, index)
            total += len(frames)
    print(f"{args.count + len(extra)} streams, {total} pictures, {samples} samples matched")
    if args.quality or args.quality_clip:
        quality(args)


if __name__ == "__main__":
    main()
