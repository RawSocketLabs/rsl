#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av>=14", "numpy"]
# ///
"""Play rmedia's interleaved RTSP streams over loopback with independent clients.

Check every packet time and audio payload with ffprobe. With --gstreamer,
depacketize a separate session and check every decoded picture or audio byte.
"""

import argparse
from contextlib import contextmanager
from fractions import Fraction
import hashlib
import io
import json
import os
from pathlib import Path
import select
import subprocess
import tempfile
import time
from urllib.parse import urlsplit

import av

from rtpcheck import CLIPS, make_aac, pictures, slower, stereo_opus, variable_opus


def listening_url(output, timeout=15):
    """Bound both the line length and the total wait, even after a partial write."""
    deadline = time.monotonic() + timeout
    data = bytearray()
    while len(data) < 128:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([output], [], [], remaining)[0]:
            raise TimeoutError("no complete listening address")
        chunk = os.read(output.fileno(), 128 - len(data))
        if not chunk:
            raise EOFError("server exited before printing its address")
        data.extend(chunk)
        if b"\n" in chunk:
            line, _, extra = data.partition(b"\n")
            assert not extra, extra
            return line.decode("ascii").removesuffix("\r")
    raise ValueError("listening address too long")


@contextmanager
def serve(rmedia, source, codec, limit, ip):
    host = f"[{ip}]" if ":" in ip else ip
    flags = ["--video"] if codec == "h264" else [f"--{codec}", "--include-trimmed"]
    command = [rmedia, "rtsp", source, f"{host}:0", "--packet-bytes", str(limit), *flags]
    with subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE) as server:
        try:
            url = listening_url(server.stdout)
            parsed = urlsplit(url)
            assert parsed.port and url == f"rtsp://{host}:{parsed.port}/media/", url
            yield url
            assert server.wait(timeout=5) == 0, (source, server.returncode)
            assert not server.stdout.read()
        finally:
            if server.poll() is None:
                server.kill()
                server.wait()


def original(source, codec):
    """Preserve decoding order. The first encoded audio packet includes priming."""
    with av.open(source) as media:
        stream = media.streams.video[0] if codec == "h264" else media.streams.audio[0]
        assert stream.codec_context.name == codec
        rate = 90_000 if codec == "h264" else stream.codec_context.sample_rate
        packets = [p for p in media.demux(stream) if p.size]
        assert packets
        pts = [round((p.pts - packets[0].pts) * stream.time_base * rate) for p in packets]
        audio = [] if codec == "h264" else [bytes(p) for p in packets]
        return rate, pts, audio


def probe(url, codec, rate, pts, audio):
    result = subprocess.run([
        "ffprobe", "-v", "error", "-rtsp_transport", "tcp", "-show_packets",
        "-count_frames", "-show_data_hash", "sha256", "-show_entries",
        "stream=codec_name,time_base,nb_read_frames:packet=pts,data_hash",
        "-of", "json", url,
    ], check=True, stdout=subprocess.PIPE, timeout=20)
    report = json.loads(result.stdout)
    stream, = report["streams"]
    assert stream["codec_name"] == codec and Fraction(stream["time_base"]) == Fraction(1, rate)
    packets = report["packets"]
    assert len(packets) == len(pts) == int(stream["nb_read_frames"]), (stream, len(packets), len(pts))
    for i, (packet, expected) in enumerate(zip(packets, pts, strict=True)):
        # The H.264 parser can leave the first zero PTS unset during startup.
        if codec != "h264" or i or "pts" in packet:
            assert packet["pts"] == expected, (i, packet, expected)
        if audio:
            assert packet["data_hash"] == "SHA256:" + hashlib.sha256(audio[i]).hexdigest(), i


def gstreamer(url, source, codec, audio):
    depay = {
        "h264": ["rtph264depay", "!", "video/x-h264,stream-format=byte-stream,alignment=au"],
        "aac": ["rtpmp4gdepay"],
        "opus": ["rtpopusdepay"],
    }[codec]
    data = subprocess.run([
        "gst-launch-1.0", "-q", "rtspsrc", f"location={url}", "protocols=tcp", "latency=50",
        "!", *depay, "!", "fdsink", "fd=1", "sync=false",
    ], check=True, stdout=subprocess.PIPE, timeout=20).stdout
    if codec == "h264":
        assert pictures(io.BytesIO(data)) == pictures(source), source
    else:
        assert data == b"".join(audio), source


def presentations(rmedia, folder):
    native = folder / "native.mp4"
    subprocess.run([
        rmedia, "convert", CLIPS / "talk.mp4", native, "--video-only", "h264", "--key-interval", "7",
    ], check=True, stdout=subprocess.DEVNULL, timeout=30)
    slow = folder / "slow.mp4"
    slower(slow)
    aac = folder / "stereo.mp4"
    make_aac(aac, 44_100, 2, 1)
    variable = folder / "variable.opus"
    variable_opus(variable)
    stereo = folder / "stereo.opus"
    stereo_opus(rmedia, stereo)
    return [
        (CLIPS / "x264.mp4", "h264", 80),
        (CLIPS / "talk.mp4", "h264", 1328),
        (CLIPS / "talk.frag.mp4", "h264", 400),
        (native, "h264", 1200),
        (slow, "h264", 200),
        (CLIPS / "talk.mp4", "aac", 90),
        (aac, "aac", 1328),
        (CLIPS / "talk.opus", "opus", 80),
        (variable, "opus", 1328),
        (stereo, "opus", 1328),
    ]


def main():
    if not __debug__:
        raise SystemExit("RTSP checks require assertions. Run without -O or PYTHONOPTIMIZE.")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rmedia", type=Path)
    parser.add_argument("--gstreamer", action="store_true", help="also check rtspsrc and RTP depayloaders")
    parser.add_argument("--ipv6", action="store_true", help="repeat over IPv6 loopback")
    options = parser.parse_args()
    rmedia = options.rmedia.resolve()
    addresses = ["127.0.0.1", "::1"] if options.ipv6 else ["127.0.0.1"]
    with tempfile.TemporaryDirectory() as directory:
        for source, codec, limit in presentations(rmedia, Path(directory)):
            rate, pts, audio = original(source, codec)
            for ip in addresses:
                with serve(rmedia, source, codec, limit, ip) as url:
                    probe(url, codec, rate, pts, audio)
                if options.gstreamer:
                    with serve(rmedia, source, codec, limit, ip) as url:
                        gstreamer(url, source, codec, audio)
                print(f"{ip}  {source.name}  {codec}/{rate}  {len(pts)} packets", flush=True)


if __name__ == "__main__":
    main()
