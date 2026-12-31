#!/usr/bin/env -S uv run --quiet --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av", "numpy", "pillow"]
# ///
"""Check the pictures of `rmedia thumbnail` against those that FFmpeg makes.

thumbcheck.py <RMEDIA> [COUNT] [--seed <FIRST>] [--keep <DIR>] [--av1 | --hevc | --vp9 | --vp9-alpha]

Makes COUNT clips of H.264 with NVENC or x264, or of Motion JPEG. With --av1 it makes AV1 with libaom instead, some
with film grain. With --hevc it makes open and closed GOPs with x265. With --vp9 it makes VP9 with libvpx,
including RGB, 4:4:0 and odd picture sizes. With --vp9-alpha it also checks a separate VP9 opacity stream,
including shrinking in linear light. It varies size,
frame rate, keyframe interval, picture order, bit depth, shape of pixels, colors, orientation and container, then
cuts at a random time. It asks for pictures with and without `--at` and `--keyframe`. It finds the matching frame
among those PyAV decodes. For VP9, libvpx supplies the pixels. FFmpeg's zscale converts YUV to RGB and NumPy
turns and resizes it.

No sample may be off by more than 1 of 255. It is 4 for Motion JPEG, whose decoders may round differently, and where colors
go from 0 to 255 and one is stored as 0, as zscale can't hold the lowest of those. The picture has to be more like the
right frame than like those next to it. Its size has to be right, and so does what is said of it: no word of damage, and
whether its colors were guessed.
"""

from argparse import ArgumentParser
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
from fractions import Fraction
from io import BytesIO
from pathlib import Path
import json
import os
import random
import re
import struct
import subprocess
import sys
import tempfile

# Several clips are checked at once, so each has to do with one thread.
os.environ["OPENBLAS_NUM_THREADS"] = "1"

import av
import numpy as np
from PIL import Image

# What a check may end with.
RIGHT = ("right", "refused")

# A frame that comes on less than this after the time that is asked for is meant too.
AFTER = Fraction(1, 1000)

COLORS = {"bt709": 1, "smpte170m": 6, "bt470bg": 5}

# Where red, green, blue and white of these primaries are (x and y, table 2 of H.273).
PLACES = {
    1: [(0.640, 0.330), (0.300, 0.600), (0.150, 0.060), (0.3127, 0.3290)],
    5: [(0.640, 0.330), (0.290, 0.600), (0.150, 0.060), (0.3127, 0.3290)],
    6: [(0.630, 0.340), (0.310, 0.595), (0.155, 0.070), (0.3127, 0.3290)],
}


def run(*command, **more):
    return subprocess.run([str(part) for part in command], capture_output=True, **more)


def make(pick, folder, codec):
    """A clip, and what is odd about it."""
    usual = [(1280, 720), (720, 480), (720, 576), (640, 578)]
    small = (2 * pick.randint(80, 200), 2 * pick.randint(60, 120))
    width, height = pick.choice(usual) if pick.random() < 0.15 else small
    rate = pick.choice(["25", "30000/1001", "50", "24"])
    bits = pick.choice([8, 8, 10, 12] if codec else [8, 8, 8, 10])
    reordered = pick.choice([0, 0, 1, 2, 3])
    gop = pick.randint(reordered + 2, 40)
    seconds = pick.uniform(1.5, 5)
    shape = pick.choice(["1/1", "1/1", "4/3", "8/9", "32/27"])
    matrix, primaries = pick.choice([None, *COLORS]), pick.choice([None, *COLORS])
    is_full = pick.random() < 0.3
    has_sound = pick.random() < 0.6
    turned = pick.choice([0, 0, 90, 180, 270])
    is_flipped = pick.random() < 0.3
    cut = pick.choice([0, 0, pick.uniform(0.1, 1)])
    webm = codec in ("AV1", "VP9", "VP9-alpha")
    kind = pick.choice(["mp4", "webm" if webm else "mov", "mkv", "frag.mp4"])
    coder = codec or pick.choice(["NVENC", "x264", "MJPEG"])
    quantizer = pick.randint(10, 35)

    first = folder / "first.mp4"
    source = f"testsrc2=s={width}x{height}:r={rate},setsar={shape}"
    shown = "yuv420p" if bits == 8 else "yuv420p10le"
    video = ["-f", "lavfi", "-i", source]
    coded = ["-c:v", "copy"]
    if coder == "AV1":
        # Leave room for hidden frames between keyframes.
        gop = max(8, gop)
        layout = pick.choice(["420", "420", "422", "444"])
        shown = f"yuv{layout}p" + (f"{bits}le" if bits > 8 else "")
        coded = ["-c:v", "libaom-av1", "-threads", 1, "-cpu-used", 7, "-g", gop, "-crf", quantizer, "-pix_fmt", shown]
        coded += ["-color_range", "pc" if is_full else "tv"]
        if matrix:
            coded += ["-colorspace", matrix, "-color_primaries", primaries or "unknown", "-color_trc", "bt709"]
        if pick.random() < 0.5:
            coded += ["-aom-params", f"film-grain-test={pick.randint(1, 16)}"]
    elif coder == "HEVC":
        layout = pick.choice(["420", "420", "422", "444"])
        shown = f"yuv{layout}p" + (f"{bits}le" if bits > 8 else "")
        settings = f"pools=none:frame-threads=1:log-level=error:info=0:scenecut=0:keyint={gop}:bframes={reordered}"
        settings += f":open-gop={pick.randrange(2)}:b-adapt=0:qp={quantizer}:range={'full' if is_full else 'limited'}"
        if matrix:
            settings += f":colormatrix={matrix}:colorprim={primaries or 2}:transfer=bt709"
        if layout == "420":
            settings += f":chromaloc={pick.choice([0, 2])}"
        coded_by_x265(source, shown, rate, seconds, settings, folder / "video.mp4")
        video = ["-i", folder / "video.mp4"]
    elif coder == "VP9-alpha":
        # A moving mask with clear, translucent and opaque regions. Force a WebM
        # or Matroska intermediate so both copies must keep the alpha stream.
        kind = pick.choice(["webm", "mkv"])
        first = folder / f"first.{kind}"
        shown = "yuva420p"
        width, height = small[0] + pick.randrange(2), small[1] + pick.randrange(2)
        matrix = primaries = "bt709"
        location = pick.choice(["left", "topleft"])
        wave = pick.randint(13, 47)
        source = f"testsrc2=s={small[0]}x{small[1]}:r={rate},format={shown}"
        source += f",scale={width}:{height},format={shown},setsar={shape}"
        source += f",geq=lum='p(X,Y)':cb='p(X,Y)':cr='p(X,Y)':a='clip(128+178*sin((X+Y+5*N)/{wave}),0,255)'"
        video = ["-f", "lavfi", "-i", source]
        coded = ["-c:v", "libvpx-vp9", "-threads", 1, "-speed", 4, "-g", gop, "-pix_fmt", shown]
        coded += ["-colorspace", matrix, "-color_primaries", primaries, "-color_trc", "bt709"]
        coded += ["-color_range", "pc" if is_full else "tv", "-chroma_sample_location", location]
        coded += ["-lossless", "1"] if pick.random() < 0.25 else ["-crf", quantizer, "-b:v", 0]
    elif coder == "VP9":
        # MP4 has no 4:4:0 entry in vpcC. Matroska carries the layout in the stream.
        layouts = ["yuv420p", "yuv422p", "yuv444p", "gbrp"]
        if kind in ("webm", "mkv"):
            layouts.append("yuv440p")
            first = folder / f"first.{kind}"
        layout = pick.choice(layouts)
        shown = layout + (f"{bits}le" if bits > 8 else "")
        if pick.random() < 0.5:
            width += pick.randint(0, 1)
            height += pick.randint(0, 1)
        location = pick.choice(["left", "topleft"])
        source += f",format={shown},scale={width}:{height},format={shown},setsar={shape}"
        video = ["-f", "lavfi", "-i", source]
        if layout == "gbrp":
            matrix, primaries, is_full = "rgb", "bt709", True
        else:
            matrix = primaries = pick.choice([None, "bt709", "smpte170m"])
        coded = ["-c:v", "libvpx-vp9", "-threads", 1, "-speed", 4, "-g", gop, "-crf", quantizer, "-b:v", 0]
        coded += ["-pix_fmt", shown, "-color_range", "pc" if is_full else "tv", "-chroma_sample_location", location]
        if matrix:
            transfer = "iec61966-2-1" if layout == "gbrp" else "bt709"
            coded += ["-colorspace", matrix, "-color_primaries", primaries, "-color_trc", transfer]
    elif coder == "MJPEG":
        # Each picture is a keyframe, and there is only one way to store the colors.
        shown, matrix, primaries = pick.choice(["yuvj420p", "yuvj422p", "yuvj444p"]), None, None
        coded = ["-c:v", "mjpeg", "-pix_fmt", shown, "-q:v", pick.randint(2, 15)]
    elif coder == "NVENC":
        coded = ["-c:v", "h264_nvenc", "-g", gop, "-bf", reordered, "-qp", quantizer]
        # The colors that are asked for with other options are not those that end up in the file.
        said = f"format={'yuv420p' if bits == 8 else 'p010le'},setparams=range={'full' if is_full else 'limited'}"
        if matrix:
            said += f":colorspace={matrix}:color_trc=bt709:color_primaries={primaries or 'unknown'}"
        coded += ["-vf", said]
    else:
        settings = f"keyint={gop}:bframes={reordered}:qp={quantizer}:sar={shape}:threads=1:cabac={pick.randint(0, 1)}"
        settings += f":slices={pick.randint(1, 3)}:range={'pc' if is_full else 'tv'}"
        if matrix:
            settings += f":colormatrix={matrix}:colorprim={primaries or 'undef'}:transfer=bt709"
        raw = run("ffmpeg", "-v", "error", *video, "-t", seconds, "-pix_fmt", shown, "-f", "rawvideo", "-")
        coded_by_x264(raw.stdout, (width, height), shown, rate, settings, folder / "video.mp4")
        video = ["-i", folder / "video.mp4"]
    made = ["ffmpeg", "-v", "error", *video]
    if has_sound:
        made += ["-f", "lavfi", "-i", "sine=440:r=48000", "-c:a", "libopus" if kind == "webm" else "aac"]
    done = run(*made, "-t", seconds, *coded, first)
    if done.returncode:
        sys.exit(done.stderr.decode())

    clip = folder / f"clip.{kind}"
    copied = ["ffmpeg", "-v", "error", "-display_rotation:v:0", turned]
    if is_flipped:
        copied += ["-display_hflip:v:0"]
    if cut:
        copied += ["-ss", cut]
    copied += ["-i", first, "-map", "0", "-c", "copy"]
    if kind == "frag.mp4":
        copied += ["-movflags", "frag_keyframe+empty_moov+default_base_moof"]
    done = run(*copied, clip)
    if done.returncode:
        sys.exit(done.stderr.decode())
    odd = f"{coder} {shown} {width}x{height} {rate} g{gop} b{reordered} {shape}"
    odd = f"{odd} {matrix} {primaries} full={is_full}"
    return clip, f"{odd} turned={turned} flipped={is_flipped} cut={cut:.3f} {kind}"


def coded_by_x264(raw, size, shown, rate, settings, new):
    """The video that ffmpeg itself may have no encoder for."""
    width, height = size
    kind = "<u2" if shown.endswith("10le") else "u1"
    pictures = np.frombuffer(raw, kind).reshape(-1, height * 3 // 2, width)
    with av.open(str(new), "w") as made:
        stream = made.add_stream("libx264", rate=Fraction(rate))
        coder = stream.codec_context
        coder.width, coder.height, coder.pix_fmt = width, height, shown
        coder.options = {"x264-params": settings}
        for number, picture in enumerate(pictures):
            frame = av.VideoFrame(width, height, shown)
            rows = [picture[:height], *picture[height:].reshape(2, height // 2, width // 2)]
            for plane, samples in zip(frame.planes, rows):
                padded = np.zeros((plane.height, plane.line_size // samples.itemsize), kind)
                padded[:, : samples.shape[1]] = samples
                plane.update(padded.tobytes())
            frame.pts, frame.time_base = number, 1 / Fraction(rate)
            made.mux(stream.encode(frame))
        made.mux(stream.encode(None))


def coded_by_x265(source, shown, rate, seconds, settings, new):
    """Use PyAV's x265 even on machines where the system ffmpeg lacks it."""
    with av.open(f"{source},format={shown}", format="lavfi") as raw, av.open(str(new), "w") as made:
        video = raw.streams.video[0]
        stream = made.add_stream("libx265", rate=Fraction(rate))
        coder = stream.codec_context
        coder.width, coder.height, coder.pix_fmt = video.codec_context.width, video.codec_context.height, shown
        coder.sample_aspect_ratio = video.sample_aspect_ratio
        coder.codec_tag = "hvc1"
        coder.options = {"preset": "veryfast", "x265-params": settings}
        for index, frame in enumerate(raw.decode(video)):
            if index >= round(seconds * Fraction(rate)):
                break
            frame.pict_type = 0
            made.mux(stream.encode(frame))
        made.mux(stream.encode(None))


def turn(clip):
    """Where the track's matrix takes a point (x, y): (a x + c y, b x + d y)."""
    shown = "stream_side_data=displaymatrix"
    done = run("ffprobe", "-v", "error", "-select_streams", "v", "-show_entries", shown, "-of", "json", clip)
    data = json.loads(done.stdout)["streams"][0].get("side_data_list", [])
    if not data:
        return [[1, 0], [0, 1]]
    rows = [line.split(":")[1].split() for line in data[0]["displaymatrix"].strip().splitlines()]
    return [[round(int(value) / 65536) for value in row[:2]] for row in rows[:2]]


def atoms(data, *path):
    """The bodies of all atoms at this path."""
    at = 0
    while at + 8 <= len(data):
        size, name = struct.unpack_from(">I4s", data, at)
        head = 8
        if size == 1:
            size, head = struct.unpack_from(">Q", data, at + 8)[0], 16
        size = size or len(data) - at
        if name == path[0]:
            body = data[at + head : at + size]
            yield from atoms(body, *path[1:]) if path[1:] else [body]
        at += size


def clock(header):
    """Units in a second, of an `mvhd` or `mdhd`."""
    return struct.unpack_from(">I", header, 20 if header[0] else 12)[0]


def edit_lists(clip):
    """Read each track's delay and played intervals directly. FFmpeg can round the start to the next frame."""
    if clip.suffix in (".mkv", ".webm"):
        return None
    [moov] = atoms(clip.read_bytes(), b"moov")
    movie = clock(next(atoms(moov, b"mvhd")))
    found = []
    for track in atoms(moov, b"trak"):
        media = clock(next(atoms(track, b"mdia", b"mdhd")))
        empty, played = Fraction(0), []
        for body in atoms(track, b"edts", b"elst"):
            entry = struct.Struct(">Qqi" if body[0] else ">Iii")
            for nth in range(struct.unpack_from(">I", body, 4)[0]):
                duration, at, _ = entry.unpack_from(body, 8 + nth * entry.size)
                if at < 0:
                    assert not played, "empty edit after playback"
                    empty += Fraction(duration, movie)
                else:
                    played.append((Fraction(at, media), Fraction(duration, movie)))
        found.append((empty, played))
    return found


def single_edit(track):
    """Delay, start and optional duration of a track with at most one played interval."""
    empty, played = track
    assert len(played) <= 1, "several edits"
    start, length = played[0] if played else (Fraction(0), None)
    return empty, start, length or None


def vp9_siting(clip, video):
    """PyAV exposes the Matroska fields but does not report the chroma position from vpcC."""
    if clip.suffix in (".webm", ".mkv"):
        location = video.codec_context.chroma_sample_location
        if not location:
            return "left" if "440" in video.format.name else "topleft"
        return {1: "left", 3: "topleft"}[location]
    entries = atoms(clip.read_bytes(), b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd")
    entry = next(entry for table in entries for entry in atoms(table[8:], b"vp09"))
    setup = next(atoms(entry[78:], b"vpcC"))
    return "left" if ((setup[6] >> 1) & 7) == 0 else "topleft"


def frames(clip, *, alpha=False):
    """The shape of the pixels, and all frames that are shown: when, whether each is a keyframe, which one of all that are
    decoded, and how to read its planes. Then about when the last one ends."""
    lists = edit_lists(clip)
    edited = None if lists is None else [single_edit(track) for track in lists]
    options = {} if edited is None else {"ignore_editlist": "1"}
    times = {}
    with av.open(str(clip), options=options) as opened:
        for packet in opened.demux():
            if packet.pts is not None:
                times.setdefault(packet.stream.index, []).append(packet.pts * packet.time_base)
    edited = edited or [(Fraction(0), Fraction(0), None)] * len(times)
    starts = {index: edited[index][0] + max(min(all) - edited[index][1], 0) for index, all in times.items()}
    first = min(starts.values())

    found = []
    with av.open(str(clip), options=options) as opened:
        video = opened.streams.video[0]
        shape = video.sample_aspect_ratio or Fraction(1)
        empty, start, length = edited[video.index]
        ends = sorted(times[video.index])
        final = 2 * ends[-1] - ends[-2]
        is_jpeg = video.codec_context.name == "mjpeg"
        siting = "center" if is_jpeg else "left"
        if video.codec_context.name == "vp9":
            siting = vp9_siting(clip, video)
        elif video.codec_context.name == "hevc" and video.codec_context.chroma_sample_location == 3:
            siting = "topleft"
        ends = dict(zip(ends, ends[1:]))
        for number, frame in enumerate(opened.decode(video)):
            time = frame.pts * frame.time_base
            is_early = time in ends and ends[time] <= start
            if is_early or (length and time >= start + length):
                continue
            # JPEG images have the primaries of sRGB, and only full range.
            colors = (int(frame.colorspace), 1 if is_jpeg else int(frame.color_primaries), int(frame.color_range))

            # These VP9 clips signal SMPTE-170 (color_space 3). PyAV exposes
            # its BT.601 matrix and leaves the primaries unknown.
            if video.codec_context.name == "vp9" and colors[:2] == (6, 2):
                colors = (6, 6, colors[2])
            # PyAV's native VP9 decoder reads only the main frame. The libvpx
            # check below requires a full extra plane for every requested frame.
            name = "yuva420p" if alpha else frame.format.name
            look = (name, frame.width, frame.height, *colors, siting)
            found.append((empty + max(time - start, 0) - first, frame.key_frame, number, look))
    end = empty + (length or final - start) - first
    return shape, sorted(found, key=lambda frame: frame[0]), end


def depth(name):
    """Bits in the samples of one of the planar formats made here."""
    return 12 if name.endswith("12le") else 10 if name.endswith("10le") else 8


def vp9_planes(clip, wanted, options):
    """Use system libvpx for pixels. Some builds of PyAV lack high-bit-depth libvpx,
    and FFmpeg's native decoder can disagree on high-bit-depth RGB."""
    numbers = sorted({frame[2] for frame in wanted})
    select = "+".join(f"eq(n\\,{n})" for n in numbers)
    ignore = ["-ignore_editlist", 1] if options else []
    done = run("ffmpeg", "-v", "error", "-xerror", "-noautorotate", *ignore, "-c:v", "libvpx-vp9", "-threads", 1,
               "-i", clip, "-map", "0:v:0", "-vf", f"select={select}", "-fps_mode", "passthrough", "-frames:v",
               len(numbers), "-threads", 1, "-f", "rawvideo", "-")
    if done.returncode or done.stderr:
        sys.exit(done.stderr.decode())
    name, width, height, *_ = wanted[0][3]
    sx = 2 if "420" in name or "422" in name else 1
    sy = 2 if "420" in name or "440" in name else 1
    samples = width * height + 2 * ((width + sx - 1) // sx) * ((height + sy - 1) // sy)
    if name == "yuva420p":
        samples += width * height
    size = samples * (2 if depth(name) > 8 else 1)
    if len(done.stdout) != len(numbers) * size:
        raise ValueError("unexpected number or size of VP9 pictures")
    planes = {n: done.stdout[i * size : (i + 1) * size] for i, n in enumerate(numbers)}
    return [(time, is_key, planes[number], look) for time, is_key, number, look in wanted]


def with_planes(clip, wanted):
    """These frames with their planes in place of their numbers."""
    options = {} if clip.suffix in (".mkv", ".webm") else {"ignore_editlist": "1"}
    numbers = {frame[2] for frame in wanted}
    planes = {}
    with av.open(str(clip), options=options) as opened:
        if opened.streams.video[0].codec_context.name == "vp9":
            return vp9_planes(clip, wanted, options)
        for number, frame in enumerate(opened.decode(opened.streams.video[0])):
            if number in numbers:
                size = 2 if depth(frame.format.name) > 8 else 1
                planes[number] = b""
                for plane in frame.planes:
                    rows = np.frombuffer(plane, "u1").reshape(-1, plane.line_size)[: plane.height, : plane.width * size]
                    planes[number] += rows.tobytes()
            if len(planes) == len(numbers):
                break
    return [(time, is_key, planes[number], look) for time, is_key, number, look in wanted]


def colors_of(look):
    """The numbers of the matrix and primaries, and what is said of them if they are guessed."""
    _, width, height, matrix, primaries, *_ = look
    is_large = width >= 1280 or height > 576
    usual = 1 if is_large or matrix == 1 else {480: 6, 576: 5}.get(height, 1)
    if matrix == 0:
        return 0, 1, None
    if matrix == 2:
        return (1, usual, "(BT.709)") if is_large else (6, usual, "(BT.601)")
    if primaries != 2:
        return matrix, primaries, None
    # For high definition that goes without saying.
    return matrix, usual, None if matrix == 1 else "(BT.709)" if usual == 1 else "(BT.601)"


def widened(planes, bits, luma, whole):
    """The planes in 16 bits. Otherwise zscale rounds the colors between samples to the bits of the source, and where
    red, green or blue is nearly none, the change of primaries makes much of that."""
    samples = np.frombuffer(planes, "u1" if bits == 8 else "<u2").astype(float)
    if whole == "limited":
        return (samples * 2 ** (16 - bits)).astype("<u2").tobytes()
    middle = np.full(len(samples), 2 ** (bits - 1))
    middle[:luma] = 0
    wide = (samples - middle) * 65535 / (2**bits - 1) + middle * 2 ** (16 - bits)
    return wide.round().clip(0, 65535).astype("<u2").tobytes()


def rgb(frame):
    """Planes as RGB values, with 16-bit precision for chroma interpolation."""
    planes, (name, width, height, *_, extent, siting) = frame[2:]
    if name == "yuva420p":
        n = width * height
        opacity = np.frombuffer(planes[-n:], "u1").reshape(height, width)
        color = (*frame[:2], planes[:-n], ("yuv420p", *frame[3][1:]))
        return np.dstack([rgb(color), opacity])
    if name.startswith("gbrp"):
        samples = np.frombuffer(planes, "u1" if depth(name) == 8 else "<u2")
        green, blue, red = samples.reshape(3, height, width).astype(float)
        return np.stack([red, green, blue], axis=2) * (255 / (2**depth(name) - 1))
    names = {number: name for name, number in COLORS.items()}
    space, primaries, _ = colors_of(frame[3])
    kept = names[primaries]
    whole = "full" if extent == 2 else "limited"
    planes = widened(planes, depth(name), width * height, whole)
    layout = re.search("4..", name)[0]

    # zscale needs whole groups of samples. Extend only the last row or column of luma.
    rows = height + (height % 2 if layout in ("420", "440") else 0)
    cols = width + (width % 2 if layout in ("420", "422") else 0)
    flip = layout == "440"
    if (rows, cols) != (height, width) or flip:
        values = np.frombuffer(planes, "<u2")
        luma = values[: width * height].reshape(height, width)
        luma = np.pad(luma, ((0, rows - height), (0, cols - width)), mode="edge")
        chroma = values[width * height :]
        if flip:
            # FFmpeg has no 16-bit 4:4:0. Turn all three planes into 4:2:2 and turn the RGB result back.
            luma = luma.T
            chroma = chroma.reshape(2, rows // 2, cols).transpose(0, 2, 1)
            rows, cols, layout = cols, rows, "422"
            siting = "center" if siting == "left" else "left"
        planes = luma.tobytes() + chroma.tobytes()
    convert = f"zscale=f=bilinear:min={names[space]}:pin={kept}:tin=bt709:rin={whole}:cin={siting}"
    convert += f":m=gbr:p={kept}:t=bt709:r=full:d=none,format=gbrp16le"
    raw = ["-f", "rawvideo", "-pix_fmt", f"yuv{layout}p16le", "-s", f"{cols}x{rows}", "-i", "-"]
    done = run("ffmpeg", "-v", "error", *raw, "-vf", convert, "-f", "rawvideo", "-", input=planes)
    if done.returncode or done.stderr:
        sys.exit(done.stderr.decode())
    green, blue, red = np.frombuffer(done.stdout, "<u2").reshape(3, rows, cols).astype(float) / 257
    picture = np.stack([red, green, blue], axis=2)
    if flip:
        picture = picture.transpose(1, 0, 2)
    return picture[:height, :width]


def rendered(frame, matrix):
    """The frame in RGB at its own size, turned, and still of its own primaries."""
    picture = rgb(frame)
    (a, b), (c, d) = matrix
    if a == 0:
        # Its columns are the new rows.
        picture = picture.transpose(1, 0, 2)
        across, down = c, b
    else:
        across, down = a, d
    return picture[:: 1 if down > 0 else -1, :: 1 if across > 0 else -1]


def shares(old, new):
    """How much each of `old` samples counts in each of `new` that cover them."""
    ends = np.arange(new + 1) * old / new
    first, last = ends[:-1, None], ends[1:, None]
    at = np.arange(old)
    return (np.minimum(last, at + 1) - np.maximum(first, at)).clip(0) * new / old


def light_of(primaries):
    """What makes X, Y and Z of the light of red, green and blue."""
    red, green, blue, white = [np.array([x / y, 1, (1 - x - y) / y]) for x, y in PLACES[primaries]]
    colors = np.stack([red, green, blue], axis=1)
    return colors * np.linalg.solve(colors, white)


def shrunk(picture, size, primaries):
    """The mean of the light, in the values of sRGB. Those of video are taken for such, as most programs do."""
    transparent = picture.shape[2] == 4
    if not transparent and (picture.shape[1], picture.shape[0]) == size and primaries == 1:
        return picture
    values = picture[:, :, :3] / 255
    light = np.where(values <= 0.04045, values / 12.92, ((values + 0.055) / 1.055) ** 2.4)
    if transparent:
        # Weight light by the actual opacity before averaging. At zero opacity
        # our PNG encoder stores black, regardless of the hidden color.
        opacity = picture[:, :, 3:] / 255
        light = np.concatenate([light * opacity, opacity], axis=2)
    if (picture.shape[1], picture.shape[0]) != size:
        light = np.tensordot(shares(picture.shape[0], size[1]), light, 1)
        light = np.einsum("nx,yxc->ync", shares(picture.shape[1], size[0]), light)
    if transparent:
        opacity = light[:, :, 3:]
        light = np.divide(light[:, :, :3], opacity, out=np.zeros_like(light[:, :, :3]), where=opacity > 0)
    light = (light @ np.linalg.solve(light_of(1), light_of(primaries)).T).clip(0, 1)
    rgb = np.where(light <= 0.0031308, light * 12.92, 1.055 * light ** (1 / 2.4) - 0.055)
    return 255 * (np.concatenate([rgb, opacity], axis=2) if transparent else rgb)


def check(job):
    rmedia, seed, keep, codec = job
    pick = random.Random(seed)
    results = []
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        clip, odd = make(pick, folder, codec)
        matrix = turn(clip)
        shape, shown, final = frames(clip, alpha=codec == "VP9-alpha")
        keys = [frame for frame in shown if frame[1]]
        end = float(shown[-1][0])
        for nth in range(4):
            at = pick.choice([pick.uniform(0, end), float(pick.choice(shown)[0]) + pick.choice([0, 0.0004, 0.0012])])
            at = min(round(at, 4), end)
            # Matroska rounds the times of frames, and rmedia undoes that. So none may be at the edge of what is asked for.
            step = 0.0011 if at < 0.01 else -0.0011
            while any(abs(frame[0] - Fraction(f"{at:.4f}") - AFTER) <= AFTER / 2 for frame in shown):
                at += step
            asked, bounds = {}, {}
            if pick.random() < 0.8:
                asked["--at"] = f"{at:.4f}"
            if asked and pick.random() < 0.7:
                asked["--keyframe"] = None
            for side in ["--width", "--height"]:
                if pick.random() < 0.3:
                    bounds[side] = pick.randint(24, 200)
            new = folder / f"{nth}.png"
            words = [word for pair in (asked | bounds).items() for word in pair if word is not None]
            done = run(rmedia, "thumbnail", clip, new, *words)
            said = (done.stdout + done.stderr).decode()
            if "--at" in asked:
                wrong = answer(asked, said, Fraction(asked["--at"]), shown)
                among = keys if "--keyframe" in asked else shown
                expected = last(among, Fraction(asked["--at"])) if among else None
            else:
                # How long the last picture is on is not known to the last digit.
                wrong = None
                among = keys or shown
                expected = [last(among, final / 10 + off) for off in (Fraction(-1, 500), 0, Fraction(1, 500))]
                expected = min(expected, key=lambda frame: abs(said_time(said) - frame[0]))
            if wrong is None:
                wrong = compare(new, said, done.returncode, bounds, expected, (clip, shown), shape, matrix)
            results.append((wrong, f"seed {seed}: {odd}: {words}: {wrong}\n{said}"))
            if wrong not in RIGHT and keep:
                (Path(keep) / f"{seed}.{clip.name}").write_bytes(clip.read_bytes())
    return results


def last(frames, time):
    """The last frame that comes on until then, or the first."""
    before = [frame for frame in frames if frame[0] < time + AFTER]
    return before[-1] if before else frames[0]


def said_time(said):
    """Which time the picture is from. It is -1 if there is none."""
    found = re.search(r"^shows .* at (?:(\d+):)?(\d+):(\d+\.\d+)", said, re.MULTILINE)
    if not found:
        return -1
    hours, minutes, seconds = found.groups()
    return int(hours or 0) * 3600 + int(minutes) * 60 + Fraction(seconds)


def answer(asked, said, time, shown):
    """What is wrong with what is said of the choice. None: the picture is still to be compared."""
    on = last(shown, time)
    keys = [frame for frame in shown if frame[1]]
    is_key = "--keyframe" in asked
    if is_key and not keys:
        return None
    taken = last(keys, time) if is_key else on
    note = ""
    if taken[0] >= time + AFTER:
        note = f", its first {'keyframe' if is_key else 'picture'}"
    elif on is not taken:
        note = ", the last keyframe before "
    first = next((line for line in said.splitlines() if line.startswith("shows ")), "")
    found = re.search(r":\d+\.\d+(, .*?)?[\d:.]*$", first)
    if first and (found[1] or "") != note:
        return f"it should say {note!r}"
    return None


def fitting(whole, shape, bounds, matrix):
    """The size of the picture: with square pixels, never larger, and within the bounds."""
    high, wide = whole.shape[:2]
    shape = shape if matrix[0][0] else 1 / shape
    most = (min(wide, bounds.get("--width", wide)), min(high, bounds.get("--height", high)))
    by = min(Fraction(most[0]) / (wide * shape), Fraction(most[1], high))
    return tuple(max(1, int(side * by + Fraction(1, 2))) for side in (wide * shape, high))


def compare(new, said, code, bounds, expected, source, shape, matrix):
    if expected is None:
        return "refused" if code == 1 and "it shows no keyframe" in said else "it should be refused"
    if not new.exists():
        return "it is refused"
    if code or "damaged" in said:
        return "it is called damaged"
    if abs(said_time(said) - expected[0]) > 0.0011:
        return f"another time than {float(expected[0]):.3f}"
    guessed = colors_of(expected[3])[2]
    if guessed not in said if guessed else "colors assumed" in said:
        return "it is wrong about guessed colors"
    mode = "RGBA" if expected[3][0] == "yuva420p" else "RGB"
    with Image.open(BytesIO(new.read_bytes())) as png:
        if mode == "RGBA" and png.mode != mode:
            return "the mask was discarded"
        ours = np.asarray(png.convert(mode)).astype(float)
    size = (ours.shape[1], ours.shape[0])
    clip, shown = source
    # The nearest are the most alike.
    others = sorted((frame for frame in shown if frame[0] != expected[0]), key=lambda frame: abs(frame[0] - expected[0]))
    expected, *others = with_planes(clip, [expected, *others[:2]])
    whole = rendered(expected, matrix)
    fit = fitting(whole, shape, bounds, matrix)
    if size != fit:
        return f"{size}, not {fit}"
    primaries = colors_of(expected[3])[1]
    off = np.abs(ours - shrunk(whole, size, primaries))
    is_jpeg = expected[3][-1] == "center"
    # In full range, the least samples of color are below what zscale can take.
    planes, (name, width, height, _, _, extent, _) = expected[2:]
    samples = np.frombuffer(planes, "<u2" if depth(name) > 8 else "u1")
    chroma = samples[width * height : -width * height if name == "yuva420p" else None]
    is_cut = not name.startswith("gbrp") and extent == 2 and chroma.min() == 0
    if mode == "RGBA" and off[:, :, 3].max() > (0 if size == (whole.shape[1], whole.shape[0]) else 1):
        return f"opacity off by {off[:, :, 3].max():.1f}"
    if off.max() > (4 if is_jpeg or is_cut else 1):
        return f"off by {off.max():.1f}"
    for other in others:
        if np.abs(ours - shrunk(rendered(other, matrix), size, primaries)).mean() <= off.mean():
            return "more like another frame"
    return "right"


def main():
    parser = ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("rmedia", type=Path)
    parser.add_argument("count", type=int, nargs="?", default=100)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--keep", type=Path, help="a folder for clips with a wrong picture")
    codec = parser.add_mutually_exclusive_group()
    codec.add_argument("--av1", dest="codec", action="store_const", const="AV1", help="check AV1 with libaom, including film grain")
    codec.add_argument("--hevc", dest="codec", action="store_const", const="HEVC", help="check HEVC with x265, including leading B pictures")
    codec.add_argument("--vp9", dest="codec", action="store_const", const="VP9", help="check VP9 with libvpx at 8, 10 and 12 bits")
    codec.add_argument("--vp9-alpha", dest="codec", action="store_const", const="VP9-alpha", help="check transparent VP9 from libvpx")
    asked = parser.parse_args()
    if asked.count < 1:
        parser.error("choose at least one clip")
    jobs = [(asked.rmedia.resolve(), asked.seed + nth, asked.keep, asked.codec) for nth in range(asked.count)]
    counts = Counter()
    # NVENC only takes a few clips at a time.
    with ProcessPoolExecutor(8) as pool:
        for results in pool.map(check, jobs):
            for result, message in results:
                counts[result if result in RIGHT else "wrong"] += 1
                if result not in RIGHT:
                    print(message)
    print(f"{counts['right']} right, {counts['refused']} refused as they should be, {counts['wrong']} wrong")
    sys.exit(counts["wrong"] > 0)


if __name__ == "__main__":
    main()
