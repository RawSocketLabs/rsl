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
from math import ceil, floor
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


def decoded(path, interval=None):
    """Presentation times and pixels, rounded only when converting deeper inputs."""
    with av.open(str(path)) as movie:
        video = movie.streams.video[0]
        video.codec_context.thread_count = 1
        pixels, times = [], []
        color = None
        for frame in movie.decode(video):
            if frame.is_corrupt or frame.pts is None:
                raise ValueError(f"{path.name}: unusable picture {len(pixels)}")
            if interval is not None and frame.key_frame != (len(pixels) % interval == 0):
                raise ValueError(f"{path.name}: wrong decoded keyframe flag at {len(pixels)}")
            picture_color = (
                frame.color_range or 1, frame.colorspace, frame.color_trc, frame.color_primaries,
                frame.chroma_location,
            )
            if color is not None and picture_color != color:
                raise ValueError(f"{path.name}: unexpected color change")
            color = picture_color
            if path.stem.endswith("-10") and frame.format.name != "yuv420p10le":
                raise ValueError(f"{path.name}: expected 10 bits, got {frame.format.name}")
            if (interval is not None or path.stem.endswith("-8")) and frame.format.name not in ("yuv420p", "yuvj420p"):
                raise ValueError(f"{path.name}: expected 8 bits, got {frame.format.name}")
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
    frames, boundaries = [], []
    for data, at, until in zip(pixels, times[:-1], times[1:], strict=True):
        if max(at, start) < min(until, end):
            frames.append(data)
            boundaries.append(max(at, start) - start)
    if not frames:
        raise ValueError("empty reference selection")
    boundaries.append(min(end, times[-1]) - start)
    return frames, boundaries


def timeline(source, times):
    """Derive the output clock from the input alone, before running rmedia."""
    with av.open(str(source)) as movie:
        video = movie.streams.video[0]
        tick = Fraction(video.time_base)
        if source.suffix == ".mp4":
            return tick, times
        # These Matroska fixtures have a known regular cadence. Recover
        # their exact boundaries from the declared rate after checking the
        # stored millisecond positions, including the last picture.
        rate = Fraction(video.average_rate)
        exact = [times[0] + i / rate for i in range(len(times))]
        if any(abs(a - b) > tick / 2 for a, b in zip(times[:-1], exact[:-1], strict=True)):
            raise ValueError(f"{source.name}: irregular frame times")
        if abs(times[-1] - exact[-1]) > tick:
            raise ValueError(f"{source.name}: unexpected end time")
        return Fraction(1, rate.numerator * (1000 if rate.denominator == 1 else 1)), exact


def fragment_starts(path):
    """Offsets of top-level moof boxes, without mistaking payload bytes for headers."""
    end = path.stat().st_size
    with path.open("rb") as file:
        while file.tell() < end:
            pos = file.tell()
            size = int.from_bytes(file.read(4), "big")
            tag = file.read(4)
            if size == 1:
                size = int.from_bytes(file.read(8), "big")
            elif not size:
                size = end - pos
            if len(tag) != 4 or size < file.tell() - pos or pos + size > end:
                raise ValueError(f"{path.name}: broken top-level box at {pos}")
            if tag == b"moof":
                yield pos
            file.seek(pos + size)


def check_packets(path, mode, times, interval, size, tick, trimmed=0):
    count = len(times) - 1
    # FFmpeg's parser can repair an incorrect stss using the slice headers.
    # Inspect container markings first, then decode normally in decoded().
    with av.open(str(path), options={"fflags": "+noparse+nofillin"}) as movie:
        kind = "matroska" if mode == "mkv" else "mp4"
        if kind not in movie.format.name.split(","):
            raise ValueError(f"{path.name}: expected {kind}, got {movie.format.name}")
        if len(movie.streams) != 1 or movie.streams[0].codec_context.name != "h264":
            raise ValueError(f"{path.name}: expected one H.264 stream")
        video = movie.streams.video[0]
        if (video.codec_context.width, video.codec_context.height) != size:
            raise ValueError(f"{path.name}: wrong dimensions")
        if video.time_base != tick:
            raise ValueError(f"{path.name}: expected time base {tick}, got {video.time_base}")
        packets = [p for p in movie.demux(video) if p.size]
        if len(packets) != count:
            raise ValueError(f"{path.name}: {len(packets)} samples, expected {count}")
        for i, p in enumerate(packets):
            key = i % interval == 0
            if p.is_keyframe != key or p.dts not in (p.pts, None) or not p.duration:
                raise ValueError(f"{path.name}: wrong sync, DTS or duration at {i}")
            # A short first edit changes the next presentation time while
            # preserving the longer first duration in the sample table.
            end = times[i + 1] + (trimmed if i == 0 else 0)
            if p.pts != times[i] or p.pts + p.duration != end:
                raise ValueError(f"{path.name}: picture {i} starts at {p.pts} for {p.duration}, expected {times[i:i+2]}")
        if mode != "mkv":
            moofs = list(fragment_starts(path))
            needed = ceil(count / interval) if mode == "fragments" else 0
            if len(moofs) != needed:
                raise ValueError(f"{path.name}: expected {needed} fragments, got {len(moofs)}")
            for i, pos in enumerate(moofs):
                start = i * interval
                if not pos < packets[start].pos or (start and packets[start - 1].pos >= pos):
                    raise ValueError(f"{path.name}: misplaced fragment {i}")
        return video.codec_context.extradata


def check_pictures(path, expected, interval, color):
    _, _, got, _, actual = decoded(path, interval)
    if color[:4] != actual[:4] or (color[4] and color[4] != actual[4]):
        raise ValueError(f"{path.name}: expected colors {color}, got {actual}")
    for i, (picture, reference) in enumerate(zip(got, expected, strict=True)):
        h264encode.compare(f"{path.name} picture {i}", picture, reference)


def check(build, folder, source):
    w, h, pixels, times, color = decoded(source)
    source_tick, times = timeline(source, times)
    files = pictures = samples = 0
    cases = [("all", 26, 7), ("cut", 20, 3)]
    if source.name == "talk.mp4":
        cases.append(("first", 26, 1))
    if times[0] > 0:
        cases.append(("wait", 23, 4))
    for cut, qp, interval in cases:
        options = ["--video-only", "h264", "--quantizer", str(qp), "--key-interval", str(interval)]
        if cut == "first":
            options.extend(["--from", "0.032", "--to", "0.81"])
            frames, boundaries = select(pixels, times, Fraction(32, 1000), Fraction(81, 100))
        elif cut == "wait":
            options.extend(["--from", "0.02", "--to", "0.24"])
            frames, boundaries = select(pixels, times, Fraction(1, 50), Fraction(6, 25))
        elif cut == "cut":
            options.extend(["--from", "0.25", "--to", "0.81"])
            frames, boundaries = select(pixels, times, Fraction(1, 4), Fraction(81, 100))
        else:
            frames, boundaries = pixels, times
        modes = ("mp4",) if cut == "first" else ("mp4", "fragments", "mkv")
        for mode in modes:
            suffix = "mkv" if mode == "mkv" else "mp4"
            dst = folder / f"{source.name}-{cut}-{mode}.{suffix}"
            extra = ["--fragments", "0"] if mode == "fragments" else []
            command = [build / "rmedia", "convert", source, dst, *options, *extra]
            result = run(command, capture_output=True, text=True)
            if result.returncode or result.stderr:
                raise ValueError(f"{command}: {result.stderr}")
            tick = Fraction(1, 1000) if mode == "mkv" else source_tick
            positions = [floor(t / tick + Fraction(1, 2)) for t in boundaries]
            setup = folder / "parameters.avcc"
            trimmed = int(Fraction(32, 1000) / tick) if cut == "first" else 0
            setup.write_bytes(check_packets(dst, mode, positions, interval, (w, h), tick, trimmed))
            positions[0] -= trimmed
            durations = [(b - a) * tick for a, b in zip(positions[:-1], positions[1:], strict=True)]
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
            check_pictures(dst, expected, interval, color)
            files += 1
            pictures += len(frames)
            samples += sum(map(len, frames))
    return files, pictures, samples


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
        written, pictures, samples = map(sum, zip(*counts, strict=True))
        print(f"Verified {written} files, {pictures} pictures and {samples} samples")


if __name__ == "__main__":
    main()
