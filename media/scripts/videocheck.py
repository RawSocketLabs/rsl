#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av", "numpy"]
# ///
"""Check video conversion against independent input decoding and a direct encode.

Build rmedia and the matching example (media-h264 encode or media-av1 av1_encode) in release mode.
Pass their parent directory (usually target/release). Use --generate to add
8 and 10 bit synthetic inputs produced by libx264, libx265, libvpx and SVT-AV1.
The 10-bit and odd-sized VP9 cases use the system ffmpeg with libvpx.
With --video av1, --aom checks every file with libaom as well as dav1d.
Add --width 81 to compare resized output against exact pixel overlap matrices.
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

import av1encode
import h264encode


def generated(folder, codec):
    """A full second of motion, including B pictures, a scene cut and a short last GOP."""
    width, height, rate = 160, 96, 24
    raw = h264encode.motion(width, height, rate)
    if codec == "av1":
        # Removing one luma row and column keeps both chroma planes intact.
        path = folder / "odd.webm"
        cropped = []
        for frame in raw:
            luma = np.frombuffer(frame, np.uint8, width * height).reshape(height, width)
            cropped.append(luma[:-1, :-1].tobytes() + frame[width * height:])
        run(
            ["ffmpeg", "-nostdin", "-v", "error", "-f", "rawvideo",
             "-pix_fmt", "yuv420p", "-s", f"{width - 1}x{height - 1}", "-r", str(rate),
             "-i", "-", "-c:v", "libvpx-vp9", "-g", "9", "-cpu-used", "5", "-threads", "1", path],
            input=b"".join(cropped), check=True,
        )
        yield path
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


def dimensions(w, h, limit, even):
    if limit is None or w <= limit:
        return w, h
    unit = 2 if even else 1
    width = limit // unit * unit
    rows = floor(Fraction(width * h, unit * w) + Fraction(1, 2))
    return width, min(h // unit, max(1, rows)) * unit


def overlaps(before, after, step, center):
    """Intersect every pair of cells. Coordinates are in half-luma samples."""
    def edges(length, multiplier):
        count = ceil(Fraction(length, step))
        return (2 * step * np.arange(count + 1, dtype=np.int64) + center - step) * multiplier

    # Place the grids over the same extent. Extend the two outer
    # cells when the mapped footprint continues past the source.
    original = edges(before, after)
    scaled = edges(after, before)
    original[0] = min(original[0], scaled[0])
    original[-1] = max(original[-1], scaled[-1])
    left = np.maximum(original[None, :-1], scaled[:-1, None])
    right = np.minimum(original[None, 1:], scaled[1:, None])
    weights = np.maximum(right - left, 0)
    if not np.all(weights.sum(axis=1) == 2 * step * before):
        raise ValueError("incomplete reference coverage")
    return weights


def samples(frame, size, location):
    """Apply the reference area matrices directly to native PyAV planes."""
    if frame.format.name == "yuv420p10le":
        dtype = np.dtype("<u2")
        factor, divisor = (255, 1023) if frame.color_range == 2 else (1, 4)
    elif frame.format.name in ("yuv420p", "yuvj420p"):
        dtype = np.dtype("u1")
        factor, divisor = 1, 1
    else:
        raise ValueError(f"unexpected pixel format {frame.format.name}")
    # FFmpeg's chroma locations in order from unspecified through bottom.
    center = [(1, 2), (1, 2), (2, 2), (1, 1), (2, 1), (1, 3), (2, 3)][location]
    parts = []
    for i, plane in enumerate(frame.planes):
        values = np.frombuffer(plane, dtype).reshape(plane.height, -1)[:, :plane.width]
        area = 1
        if size != (frame.width, frame.height):
            step, (x, y) = (1, (1, 1)) if i == 0 else (2, center)
            across = overlaps(frame.width, size[0], step, x)
            down = overlaps(frame.height, size[1], step, y)
            values = down @ values @ across.T
            area = down[0].sum() * across[0].sum()
        denominator = divisor * area
        rounded = (values.astype(np.int64) * factor + denominator // 2) // denominator
        parts.append(np.minimum(255, rounded).astype(np.uint8).tobytes())
    return b"".join(parts)


def decoded(path, interval=None, *, limit=None, even=False):
    """Presentation times and pixels, rounded only when converting deeper inputs."""
    with av.open(str(path)) as movie:
        video = movie.streams.video[0]
        video.codec_context.thread_count = 1
        pixels, times = [], []
        color = size = None
        vp9 = video.codec_context.codec.canonical_name == "vp9"
        for frame in movie.decode(video):
            if frame.is_corrupt or frame.pts is None:
                raise ValueError(f"{path.name}: unusable picture {len(pixels)}")
            if interval is not None and frame.key_frame != (len(pixels) % interval == 0):
                raise ValueError(f"{path.name}: wrong decoded keyframe flag at {len(pixels)}")
            picture_color = (
                frame.color_range or 1, frame.colorspace, frame.color_trc, frame.color_primaries,
                frame.chroma_location,
            )
            # The VP9 fixtures use top-left chroma. FFmpeg can leave
            # this unset if the container does not specify a location.
            if vp9 and not picture_color[4]:
                picture_color = (*picture_color[:4], 3)
            if color is not None and picture_color != color:
                raise ValueError(f"{path.name}: unexpected color change")
            color = picture_color
            if path.stem.endswith("-10") and frame.format.name != "yuv420p10le":
                raise ValueError(f"{path.name}: expected 10 bits, got {frame.format.name}")
            if (interval is not None or path.stem.endswith("-8")) and frame.format.name not in ("yuv420p", "yuvj420p"):
                raise ValueError(f"{path.name}: expected 8 bits, got {frame.format.name}")
            size = dimensions(frame.width, frame.height, limit, even)
            pixels.append(samples(frame, size, color[4]))
            times.append(frame.time_base * frame.pts)
            last = frame.time_base * frame.duration
        if not times or not last:
            raise ValueError(f"{path.name}: no display interval")
        times.append(times[-1] + last)
        origin = Fraction(movie.start_time, av.time_base) if movie.start_time is not None else times[0]
        return *size, pixels, [t - origin for t in times], color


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


def check_packets(path, mode, times, interval, size, tick, trimmed, codec, qp):
    if mode in ("mkv", "webm"):
        # Both use the same demuxer. Check the actual EBML DocType.
        doc = b"webm" if mode == "webm" else b"matroska"
        with path.open("rb") as file:
            if b"\x42\x82" + bytes([0x80 | len(doc)]) + doc not in file.read(128):
                raise ValueError(f"{path.name}: expected DocType {doc!r}")
    count = len(times) - 1
    # FFmpeg's parser can repair an incorrect stss using the slice headers.
    # Inspect container markings first, then decode normally in decoded().
    with av.open(str(path), options={"fflags": "+noparse+nofillin"}) as movie:
        kind = "matroska" if mode in ("mkv", "webm") else "mp4"
        if kind not in movie.format.name.split(","):
            raise ValueError(f"{path.name}: expected {kind}, got {movie.format.name}")
        if len(movie.streams) != 1 or movie.streams[0].codec_context.codec.canonical_name != codec:
            raise ValueError(f"{path.name}: expected one {codec} stream")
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
        if codec == "av1":
            av1encode.check_indices(b"".join(map(bytes, packets)), qp, count)
        if kind == "mp4":
            moofs = list(fragment_starts(path))
            needed = ceil(count / interval) if mode == "fragments" else 0
            if len(moofs) != needed:
                raise ValueError(f"{path.name}: expected {needed} fragments, got {len(moofs)}")
            for i, pos in enumerate(moofs):
                start = i * interval
                if not pos < packets[start].pos or (start and packets[start - 1].pos >= pos):
                    raise ValueError(f"{path.name}: misplaced fragment {i}")
        return video.codec_context.extradata


def check_pictures(path, expected, interval, color, av1):
    _, _, got, _, actual = decoded(path, interval)
    if color[:4] != actual[:4] or ((av1 or color[4]) and color[4] != actual[4]):
        raise ValueError(f"{path.name}: expected colors {color}, got {actual}")
    for i, (picture, reference) in enumerate(zip(got, expected, strict=True)):
        h264encode.compare(f"{path.name} picture {i}", picture, reference)


def direct_h264(build, setup, frames, w, h, qp, interval, positions, tick, trimmed):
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
        raise ValueError(f"direct encode failed: {annex.stderr[:300]!r}")
    fixed = peak if len(set(durations)) == 1 and len(durations) > 1 else Fraction(0)
    return h264encode.reference(annex.stdout, w, h, fixed, len(frames), interval)


def direct_av1(build, frames, w, h, index, interval):
    stream = av1encode.rust(build / "examples", frames, w, h, index, interval)
    pictures = av1encode.reference(stream, w, h, len(frames), interval)
    if index == 0:
        h264encode.compare("lossless input", b"".join(pictures), b"".join(frames))
    return pictures


def check_aom(path, expected, tick):
    # Use the source clock for raw output. Rounding to an average frame
    # rate can give two pictures the same timestamp on a short first cut.
    samples = av1encode.output(
        ["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-threads", "1", "-c:v", "libaom-av1",
         "-i", path, "-fps_mode", "passthrough", "-enc_time_base", str(tick), "-threads", "1",
         "-f", "rawvideo", "-"]
    )
    h264encode.compare(f"{path.name} libaom", samples, b"".join(expected))


def check(build, folder, source, codec, aom, width):
    w, h, pixels, times, color = decoded(source, limit=width, even=codec == "h264")
    source_tick, times = timeline(source, times)
    files = pictures = samples = 0
    av1 = codec == "av1"
    assumed = av1 and not color[4] and color[2] == 2
    if assumed:
        color = (*color[:2], 1, *color[3:])
    cases = [("all", 90, 7), ("cut", 0, 3)] if av1 else [("all", 26, 7), ("cut", 20, 3)]
    if source.name == "talk.mp4":
        cases.append(("first", 26, 1))
    if times[0] > 0:
        cases.append(("wait", 23, 4))
    for cut, qp, interval in cases:
        options = ["--video-only", codec, "--quantizer", str(qp), "--key-interval", str(interval)]
        if width is not None:
            options.extend(["--width", str(width)])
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
        modes = ("mp4", "fragments", "mkv")
        if av1:
            modes += ("webm",)
            expected = direct_av1(build, frames, w, h, qp, interval)
        elif cut == "first":
            modes = ("mp4",)
        for mode in modes:
            suffix = "mp4" if mode == "fragments" else mode
            dst = folder / f"{source.name}-{cut}-{mode}.{suffix}"
            extra = ["--fragments", "0"] if mode == "fragments" else []
            command = [build / "rmedia", "convert", source, dst, *options, *extra]
            result = run(command, capture_output=True, text=True)
            if result.returncode or result.stderr:
                raise ValueError(f"{command}: {result.stderr}")
            if assumed != ("assuming BT.709 transfer for AV1" in result.stdout):
                raise ValueError(f"{dst.name}: unexpected transfer report in {result.stdout}")
            tick = Fraction(1, 1000) if mode in ("mkv", "webm") else source_tick
            positions = [floor(t / tick + Fraction(1, 2)) for t in boundaries]
            trimmed = int(Fraction(32, 1000) / tick) if cut == "first" and not av1 else 0
            config = check_packets(dst, mode, positions, interval, (w, h), tick, trimmed, codec, qp)
            if not av1:
                setup = folder / "parameters.avcc"
                setup.write_bytes(config)
                expected = direct_h264(build, setup, frames, w, h, qp, interval, positions, tick, trimmed)
            check_pictures(dst, expected, interval, color, av1)
            if aom:
                check_aom(dst, expected, tick)
            files += 1
            pictures += len(frames)
            samples += sum(map(len, frames))
    return files, pictures, samples


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("build", type=Path)
    parser.add_argument("--video", choices=("h264", "av1"), default="h264")
    parser.add_argument("--width", type=int, help="maximum video width in pixels")
    parser.add_argument("--generate", action="store_true")
    parser.add_argument("--aom", action="store_true")
    args = parser.parse_args()
    if args.width is not None and not (1 + (args.video == "h264") <= args.width <= 0xffffffff):
        parser.error("expected a positive u32 width, at least 2 for H.264")
    if args.aom and args.video != "av1":
        parser.error("--aom needs --video av1")
    clips = Path(__file__).resolve().parents[1] / "media/tests/clips"
    files = ["talk.mp4", "talk.frag.mp4", "x264.mp4", "talk.mkv", "talk.webm", "turn.mp4", "av1.webm"]
    with TemporaryDirectory() as tmp:
        folder = Path(tmp)
        sources = [clips / name for name in files]
        if args.generate:
            sources.extend(generated(folder, args.video))
        counts = []
        for source in sources:
            try:
                counts.append(check(args.build, folder, source, args.video, args.aom, args.width))
            except Exception as error:
                error.add_note(f"{source.name} to {args.video}")
                raise
        written, pictures, samples = map(sum, zip(*counts, strict=True))
        print(f"Verified {written} files, {pictures} pictures and {samples} samples")


if __name__ == "__main__":
    main()
