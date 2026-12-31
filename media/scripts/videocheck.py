#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av", "numpy"]
# ///
"""Check video conversion against independent input decoding and a direct encode.

Run after building rmedia and the media-h264 encode example in release mode.
Pass their parent directory (usually target/release). Use --generate to add
8 and 10 bit synthetic inputs produced by libx264, libx265, libvpx and SVT-AV1.
The 10-bit VP9 case uses the system ffmpeg with high bit depth libvpx.
All generated files are temporary. No network access or external clips needed.
"""

from argparse import ArgumentParser
from fractions import Fraction
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory

import av
import numpy as np

import h264encode


def generated(folder):
    """A full second of motion, including B pictures, a scene cut and a short last GOP."""
    width, height, rate = 160, 96, 24
    raw = h264encode.motion(width, height, rate)
    options = {
        "libx264": {"x264-params": "keyint=9:bframes=3:threads=1"},
        "libx265": {"x265-params": "keyint=9:bframes=3:pools=none:frame-threads=1:log-level=error"},
        "libvpx-vp9": {"cpu-used": "5", "lag-in-frames": "8", "auto-alt-ref": "1"},
        "libsvtav1": {"preset": "10", "svtav1-params": "lp=1"},
    }
    for name, settings in options.items():
        for bits in (8, 10):
            suffix = "mp4" if name in ("libx264", "libx265") else "webm"
            path = folder / f"{name}-{bits}.{suffix}"
            if name == "libvpx-vp9" and bits == 10:
                # Many PyAV wheels include only the 8-bit libvpx encoder.
                run(
                    ["ffmpeg", "-nostdin", "-v", "error", "-f", "rawvideo",
                     "-pix_fmt", "yuv420p", "-s", f"{width}x{height}", "-r", str(rate),
                     "-i", "-", "-c:v", name, "-pix_fmt", "yuv420p10le", "-g", "9",
                     "-cpu-used", "5", "-threads", "1", path],
                    input=b"".join(raw), check=True,
                )
                yield path
                continue
            with av.open(str(path), "w") as movie:
                stream = movie.add_stream(name, rate=rate)
                codec = stream.codec_context
                codec.width, codec.height = width, height
                codec.pix_fmt = "yuv420p" if bits == 8 else "yuv420p10le"
                codec.thread_count = 1
                codec.gop_size = 9
                codec.options = settings
                if name == "libx265":
                    codec.codec_tag = "hvc1"
                for i, data in enumerate(raw):
                    values = np.frombuffer(data, np.uint8).reshape(-1, width)
                    if i >= rate // 2:
                        values = 255 - values
                    if bits > 8:
                        values = values.astype(np.uint16) * 4 + i % 4
                    frame = av.VideoFrame.from_ndarray(values, format=codec.pix_fmt)
                    frame.pts, frame.time_base = i, Fraction(1, rate)
                    movie.mux(stream.encode(frame))
                movie.mux(stream.encode(None))
            yield path


def decoded(path):
    """Presentation times and pixels, rounded only when converting deeper inputs."""
    with av.open(str(path)) as movie:
        video = movie.streams.video[0]
        video.codec_context.thread_count = 1
        pixels, times = [], []
        color = None
        for frame in movie.decode(video):
            if frame.is_corrupt or frame.pts is None:
                raise ValueError(f"{path.name}: unusable picture {len(pixels)}")
            picture_color = (frame.color_range or 1, frame.colorspace, frame.color_trc, frame.color_primaries)
            if color is not None and picture_color != color:
                raise ValueError(f"{path.name}: unexpected color change")
            color = picture_color
            image = frame.to_ndarray()
            if frame.format.name == "yuv420p10le":
                if frame.color_range == 2:
                    image = (image.astype(np.uint32) * 255 + 511) // 1023
                else:
                    image = np.minimum(255, (image + 2) // 4)
            elif frame.format.name not in ("yuv420p", "yuvj420p"):
                raise ValueError(f"{path.name}: unexpected pixel format {frame.format.name}")
            pixels.append(image.astype(np.uint8).tobytes())
            times.append(frame.time_base * frame.pts)
            last = frame.time_base * frame.duration
        if not times or not last:
            raise ValueError(f"{path.name}: no display interval")
        times.append(times[-1] + last)
        codec = video.codec_context
        origin = Fraction(movie.start_time, av.time_base) if movie.start_time is not None else times[0]
        return codec.width, codec.height, pixels, [t - origin for t in times], color


def select(pixels, times, start, end):
    """Include pictures on screen at either boundary and clip their durations."""
    start = max(times[0], start)
    frames, boundaries = [], []
    for data, at, until in zip(pixels, times[:-1], times[1:], strict=True):
        if max(at, start) < min(until, end):
            frames.append(data)
            boundaries.append(max(at, start) - start)
    if not frames:
        raise ValueError("empty reference selection")
    boundaries.append(min(end, times[-1]) - start)
    return frames, boundaries


def check_file(path, expected, times, interval, size, color, source_grid):
    with av.open(str(path)) as movie:
        if len(movie.streams) != 1 or movie.streams[0].codec_context.name != "h264":
            raise ValueError(f"{path.name}: expected one H.264 stream")
        video = movie.streams.video[0]
        if (video.codec_context.width, video.codec_context.height) != size:
            raise ValueError(f"{path.name}: wrong dimensions")
        packets = [p for p in movie.demux(video) if p.size]
        if len(packets) != len(expected):
            raise ValueError(f"{path.name}: {len(packets)} samples, expected {len(expected)}")
        for i, p in enumerate(packets):
            key = i % interval == 0
            if p.is_keyframe != key or p.dts not in (p.pts, None) or not p.duration:
                raise ValueError(f"{path.name}: wrong sync, DTS or duration at {i}")
            actual = p.pts * p.time_base
            end = (p.pts + p.duration) * p.time_base
            # WebM has millisecond positions before any frame-rate recovery.
            tolerance = max(source_grid, p.time_base) / 2
            if max(abs(actual - times[i]), abs(end - times[i + 1])) > tolerance:
                raise ValueError(f"{path.name}: picture {i} at {actual}..{end}, expected {times[i:i+2]}")
    _, _, got, _, actual_color = decoded(path)
    if color != actual_color:
        raise ValueError(f"{path.name}: expected colors {color}, got {actual_color}")
    for i, (picture, reference) in enumerate(zip(got, expected, strict=True)):
        h264encode.compare(f"{path.name} picture {i}", picture, reference)


def check(build, folder, source):
    w, h, pixels, times, color = decoded(source)
    source_grid = Fraction(1, 1000) if source.suffix in (".webm", ".mkv") else 0
    pictures = samples = 0
    for cut, qp, interval in [(False, 26, 7), (True, 20, 3)]:
        options = ["--video-only", "h264", "--quantizer", str(qp), "--key-interval", str(interval)]
        if cut:
            options.extend(["--from", "0.25", "--to", "0.81"])
            frames, boundaries = select(pixels, times, Fraction(1, 4), Fraction(81, 100))
        else:
            frames, boundaries = pixels, [t - times[0] for t in times]
        for mode in ("mp4", "fragments", "mkv"):
            suffix = "mkv" if mode == "mkv" else "mp4"
            dst = folder / f"{source.name}-{cut}-{mode}.{suffix}"
            extra = ["--fragments", "0"] if mode == "fragments" else []
            command = [build / "rmedia", "convert", source, dst, *options, *extra]
            result = run(command, capture_output=True, text=True)
            if result.returncode or result.stderr:
                raise ValueError(f"{command}: {result.stderr}")
            with av.open(str(dst)) as movie:
                video = movie.streams.video[0]
                durations = [p.duration * p.time_base for p in movie.demux(video) if p.size]
                setup = folder / "parameters.avcc"
                setup.write_bytes(video.codec_context.extradata)
            peak = 1 / min(durations[:-1]) if len(durations) > 1 else Fraction(1)
            # Timing and colors change the size of the sequence parameter set.
            # Reproduce its exact byte budget, including at quantizer thresholds.
            annex = run(
                [build / "examples/encode", "--like", setup, str(peak.numerator),
                 str(peak.denominator), str(qp), str(interval)],
                input=b"".join(frames), capture_output=True,
            )
            if annex.returncode or annex.stderr or not annex.stdout:
                raise ValueError(f"{dst.name}: direct encode failed: {annex.stderr[:300]!r}")
            fixed = peak if len(set(durations)) == 1 and len(durations) > 1 else Fraction(0)
            expected = h264encode.reference(annex.stdout, w, h, fixed, len(frames), interval)
            check_file(dst, expected, boundaries, interval, (w, h), color, source_grid)
            pictures += len(frames)
            samples += sum(map(len, frames))
    return pictures, samples


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("build", type=Path)
    parser.add_argument("--generate", action="store_true")
    args = parser.parse_args()
    clips = Path(__file__).resolve().parents[1] / "media/tests/clips"
    files = ["talk.mp4", "talk.frag.mp4", "x264.mp4", "talk.mkv", "talk.webm", "turn.mp4", "av1.webm"]
    with TemporaryDirectory() as tmp:
        folder = Path(tmp)
        sources = [clips / name for name in files]
        if args.generate:
            sources.extend(generated(folder))
        counts = [check(args.build, folder, source) for source in sources]
        pictures, samples = map(sum, zip(*counts))
        print(f"Verified {len(sources) * 6} files, {pictures} pictures and {samples} samples")


if __name__ == "__main__":
    main()
