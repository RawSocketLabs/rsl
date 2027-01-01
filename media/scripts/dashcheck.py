#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av", "numpy"]
# ///
"""Check static DASH over loopback with ffprobe, PyAV and optionally GStreamer.

Only fixed names from the generated test presentations are served. ffprobe
needs its DASH demuxer. PyAV reads MP4 directly, so its libavformat does
not need DASH support.
"""

import argparse
from fractions import Fraction
import hashlib
import io
from itertools import accumulate
import json
from math import ceil
import os
from pathlib import Path
import subprocess
import tempfile
from urllib.parse import urlsplit
import xml.etree.ElementTree as ET

import av
import numpy as np

from playback import decode, serve


CLIPS = Path(__file__).resolve().parents[1] / "media/tests/clips"
NS = "{urn:mpeg:dash:schema:mpd:2011}"


def timeline(xml, pictures, packets):
    """Expand S@r and compare each boundary with the source clock."""
    mpd = ET.fromstring(xml)
    assert mpd.tag == NS + "MPD" and mpd.attrib["type"] == "static"
    period, = mpd.findall(NS + "Period")
    assert period.attrib["start"] == "PT0S"
    adaptation, = period.findall(NS + "AdaptationSet")
    representation, = adaptation.findall(NS + "Representation")
    template, = representation.findall(NS + "SegmentTemplate")
    assert template.attrib["media"] == "$Number$.m4s"
    assert template.attrib["initialization"] == "init.mp4"
    assert template.attrib["startNumber"] == "1"
    scale = int(template.attrib["timescale"])
    offset = int(template.attrib["presentationTimeOffset"])
    assert Fraction(offset, scale) == packets[0][0]
    frame = 1 / Fraction(adaptation.attrib["frameRate"])
    assert all(p[3] == frame for p in packets)
    width, height = pictures[0][:2]
    assert int(adaptation.attrib["width"]) == width
    assert int(adaptation.attrib["height"]) == height
    total = frame * len(pictures)
    duration = period.attrib["duration"]
    assert duration == mpd.attrib["mediaPresentationDuration"]
    assert duration.startswith("PT") and duration.endswith("S")
    assert Fraction(duration[2:-1]) == Fraction(int(total * 10**9), 10**9)

    entries, = template.findall(NS + "SegmentTimeline")
    assert int(entries[0].attrib["t"]) == offset
    end = offset
    lengths = []
    for entry in entries:
        assert entry.tag == NS + "S"
        assert int(entry.attrib.get("t", end)) == end
        length = int(entry.attrib["d"])
        repeat = int(entry.attrib.get("r", 0))
        assert length > 0 and 0 <= repeat < len(pictures)
        for _ in range(repeat + 1):
            lengths.append(Fraction(length, scale))
            end += length
    assert sum(lengths) == total
    return lengths, int(representation.attrib["bandwidth"])


def probe(url, packets):
    """Use the player's own DASH demuxer and integer timestamps."""
    report = subprocess.run([
        "ffprobe", "-v", "error", "-show_entries",
        "stream=time_base:packet=pts,dts,duration,data_hash",
        "-show_data_hash", "sha256", "-of", "json", url,
    ], check=True, capture_output=True, timeout=30)
    assert not report.stderr, report.stderr
    data = json.loads(report.stdout)
    stream, = data["streams"]
    base = Fraction(stream["time_base"])
    for i, (received, expected) in enumerate(zip(data["packets"], packets, strict=True)):
        pts, dts, digest, duration = expected
        assert received["data_hash"] == "SHA256:" + digest.hex(), ("packet", i)
        for field, stamp in [("pts", pts), ("dts", dts), ("duration", duration)]:
            assert received[field] * base == stamp, (field, i, stamp, received[field] * base)


def gstreamer(url, pictures):
    """Compare all displayed samples. The fixtures have unpadded I420 rows."""
    video = "videoconvert ! capsfilter caps=video/x-raw,format=I420 ! fdsink fd=1 sync=false"
    output = subprocess.run([
        "gst-launch-1.0", "-q", "playbin3", f"uri={url}",
        "video-sink=" + video, "audio-sink=fakesink sync=false",
    ], check=True, capture_output=True, timeout=45).stdout
    pos = 0
    for i, (width, height, fmt, digest) in enumerate(pictures):
        assert fmt == "yuv420p" and width % 8 == height % 2 == 0
        end = pos + width * height * 3 // 2
        assert hashlib.sha256(output[pos:end]).digest() == digest, ("GStreamer frame", i)
        pos = end
    assert len(output) == pos


def seek(url, python, pictures, lengths, frame):
    """Exercise both directions and a point inside every segment."""
    indices = [1, len(pictures) // 2, len(pictures) - 1, 0]
    for start in accumulate(lengths[:-1]):
        indices.append(int(start / frame))

    # Request the first quarter of a picture so that truncation to
    # nanoseconds never places the requested point in a previous picture.
    targets = [int((i + Fraction(1, 4)) * frame * 10**9) for i in indices]
    result = subprocess.run([
        "uv", "run", "--offline", "--no-project", "--python", python,
        "python", "-I", Path(__file__).with_name("dashseek.py"),
    ], input=json.dumps([urlsplit(url).port, targets]), text=True,
        stdout=subprocess.PIPE, check=True, timeout=60)
    for i, digest in zip([0, *indices], json.loads(result.stdout), strict=True):
        assert digest == pictures[i][-1].hex(), ("GStreamer seek", i)
    return len(targets)


def check(source, output, use_gst, python):
    pictures, _, _, streams = decode(str(source), pictures_only=True)
    # The source demuxer applies edit lists. In these clips decoding
    # starts at zero in the output, with the reorder delay in the MPD.
    start = streams["video"][0][1]
    packets = [(pts - start, dts - start, digest, duration)
               for pts, dts, digest, duration in streams["video"]]
    assert len(pictures) == len(packets)
    xml = (output / "index.mpd").read_bytes()
    init = (output / "init.mp4").read_bytes()
    lengths, bandwidth = timeline(xml, pictures, packets)
    resources = {
        "/index.mpd": (xml, "application/dash+xml"),
        "/init.mp4": (init, "video/mp4"),
    }
    pos = peak = 0
    for i, duration in enumerate(lengths, 1):
        name = f"{i}.m4s"
        part = (output / name).read_bytes()
        resources["/" + name] = (part, "video/iso.segment")
        peak = max(peak, ceil(8 * len(part) / duration))

        # Fresh MP4 demuxer and decoder, with no state from earlier files.
        frames, _, _, split = decode(io.BytesIO(init + part))
        end = pos + len(frames)
        assert frames == pictures[pos:end], ("segment pictures", i)
        assert split["video"] == packets[pos:end], ("segment packets", i)
        assert sum(p[3] for p in split["video"]) == duration, ("segment duration", i)
        pos = end
    assert peak == bandwidth and pos == len(pictures)
    assert set(resources) == {"/" + p.name for p in output.iterdir()}
    with serve(resources, "/index.mpd") as (url, _):
        probe(url, packets)
        if use_gst:
            gstreamer(url, pictures)
        seeks = seek(url, python, pictures, lengths, packets[0][3]) if python else 0
    return len(lengths), len(pictures), seeks


def large_clip(path):
    """Exercise many HTTP requests and a 24000/1001 clock with B pictures."""
    random = np.random.default_rng(176)
    with av.open(path, "w") as movie:
        video = movie.add_stream("libx264", rate=Fraction(24000, 1001))
        codec = video.codec_context
        codec.width = 320
        codec.height = 180
        codec.pix_fmt = "yuv420p"
        codec.options = {"preset": "veryfast", "x264-params": "keyint=24:scenecut=0:bframes=2"}
        for i in range(240):
            planes = random.integers(0, 256, (270, 320), dtype=np.uint8)
            frame = av.VideoFrame.from_ndarray(planes, format="yuv420p")
            frame.pts = i
            movie.mux(video.encode(frame))
        movie.mux(video.encode())
    assert path.stat().st_size > 2 * 1024 * 1024


def forced_split(rmedia, root):
    """One more sample than the MP4 fragment table limit, all IDRs."""
    seed = io.BytesIO()
    with av.open(seed, "w", format="mp4") as movie:
        video = movie.add_stream("libx264", rate=30)
        codec = video.codec_context
        codec.width = codec.height = 32
        codec.pix_fmt = "yuv420p"
        codec.options = {"x264-params": "keyint=1:bframes=0:scenecut=0"}
        for i in range(4):
            data = np.full((48, 32), 128, dtype=np.uint8)
            data[:32] = 64 + 30 * i
            frame = av.VideoFrame.from_ndarray(data, format="yuv420p")
            frame.pts = i
            movie.mux(video.encode(frame))
        movie.mux(video.encode())

    source = root / "long.mp4"
    count = (3 << 17) + 1
    seed.seek(0)
    with av.open(seed) as short, av.open(source, "w", options={"movie_timescale": "30000"}) as long:
        video = short.streams.video[0]
        track = long.add_stream_from_template(video)
        track.time_base = Fraction(1, 30000)
        even, odd = [bytes(p) for p in short.demux(video) if p.size][-2:]
        for i in range(count):
            packet = av.Packet(odd if i % 2 else even)
            packet.stream = track
            packet.time_base = Fraction(1, 30000)
            packet.pts = packet.dts = i * 1000
            packet.duration = 1000
            packet.is_keyframe = True
            long.mux(packet)

    output = root / "long"
    subprocess.run([rmedia, "dash", source, output, "--segment-duration", "20000"],
                   check=True, timeout=90, stdout=subprocess.DEVNULL)
    resources = {
        "/index.mpd": ((output / "index.mpd").read_bytes(), "application/dash+xml"),
        "/init.mp4": ((output / "init.mp4").read_bytes(), "video/mp4"),
        "/1.m4s": ((output / "1.m4s").read_bytes(), "video/iso.segment"),
    }
    assert len(list(output.iterdir())) == len(resources)
    with serve(resources, "/index.mpd") as (url, _):
        # Count in the demuxer so the long case needs no packet array.
        result = subprocess.run([
            "ffprobe", "-v", "error", "-count_packets", "-show_entries",
            "stream=nb_read_packets", "-of", "json", url,
        ], check=True, capture_output=True, timeout=60)
        assert not result.stderr, result.stderr
        stream, = json.loads(result.stdout)["streams"]
        assert int(stream["nb_read_packets"]) == count
    combined = resources["/init.mp4"][0] + resources["/1.m4s"][0]
    with av.open(io.BytesIO(combined)) as reader:
        samples = (p for p in reader.demux(video=0) if p.size)
        for i, p in zip(range(count), samples, strict=True):
            assert bytes(p) == (odd if i % 2 else even), ("forced split", i)
            assert p.pts == p.dts and p.pts * p.time_base == Fraction(i, 30)
    print(f"One DASH segment contained all {count} packets across the forced MP4 split")


def cases(rmedia, root, large):
    for name in ["talk.mp4", "talk.frag.mp4"]:
        for interval, expected in [("0", 4), ("1", 2), ("1.002", 2), (None, 1)]:
            yield CLIPS / name, interval, expected
    yield CLIPS / "x264.mp4", "0", 2
    native = root / "native.mp4"
    subprocess.run([
        rmedia, "convert", CLIPS / "talk.mp4", native,
        "--video-only", "h264", "--key-interval", "7",
    ], check=True, timeout=30, stdout=subprocess.DEVNULL)
    yield native, "0", 9
    yield native, "0.5", 3
    if large:
        movie = root / "large.mp4"
        large_clip(movie)
        yield movie, "0", 10
        yield movie, "1.01", 5


def main():
    if not __debug__:
        raise SystemExit("DASH checks need assertions. Run without -O or PYTHONOPTIMIZE.")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rmedia", type=Path)
    parser.add_argument("--gstreamer", action="store_true", help="also check playbin3 pixels")
    parser.add_argument("--large", action="store_true", help="add multi-megabyte and long x264 clips")
    parser.add_argument("--seek-python", type=Path, metavar="PYTHON",
                        help="also seek in playbin3 using this Python's gi bindings")
    args = parser.parse_args()
    os.environ["NO_PROXY"] = os.environ["no_proxy"] = "127.0.0.1"
    rmedia = args.rmedia.resolve()
    segments = pictures = seeks = 0
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder).resolve()
        for n, (source, interval, expected) in enumerate(cases(rmedia, root, args.large), 1):
            output = root / str(n)
            options = [] if interval is None else ["--segment-duration", interval]
            print(source.name, *options, flush=True)
            subprocess.run([rmedia, "dash", source, output, "--video", *options],
                           check=True, timeout=45, stdout=subprocess.DEVNULL)
            count, frames, checked = check(source, output, args.gstreamer, args.seek_python)
            seeks += checked
            assert count == expected, (count, expected)
            segments += count
            pictures += frames
        if args.large:
            forced_split(rmedia, root)
    print(f"{n} presentations, {segments} segments, {pictures} pictures and packets matched")
    if seeks:
        print(f"GStreamer matched {seeks} seeks")


if __name__ == "__main__":
    main()
