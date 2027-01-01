#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av>=14", "numpy"]
# ///
"""Receive rmedia's MP2T and RTCP on a pair of loopback UDP ports.

Compare the full transport with extract and decoded pictures with the source.
Optionally feed the collected RTP datagrams through GStreamer's depayloader.
"""

import argparse
import base64
from contextlib import contextmanager
import hashlib
import io
from pathlib import Path
import select
import socket
import struct
import subprocess
import tempfile
import time

import av


CLIPS = Path(__file__).resolve().parents[1] / "media/tests/clips"


@contextmanager
def listen(ip):
    """Reserve an adjacent pair without releasing the first port."""
    family = socket.AF_INET6 if ":" in ip else socket.AF_INET
    for _ in range(128):
        with socket.socket(family, socket.SOCK_DGRAM) as data:
            data.bind((ip, 0))
            port = data.getsockname()[1]
            if port % 2:
                continue
            with socket.socket(family, socket.SOCK_DGRAM) as control:
                try:
                    control.bind((ip, port + 1))
                except OSError:
                    continue
                yield data, control
                return
    raise RuntimeError(f"no adjacent ports available on {ip}")


def receive(rmedia, source, ip, limit):
    packets, reports = [], []
    with listen(ip) as (data, control):
        port = data.getsockname()[1]
        host = f"[{ip}]" if ":" in ip else ip
        command = [rmedia, "rtp", source, f"{host}:{port}", "--video",
                   "--datagram-bytes", str(limit)]
        with subprocess.Popen(command, stdout=subprocess.DEVNULL) as sender:
            deadline = time.monotonic() + 30
            try:
                while True:
                    done = sender.poll() is not None
                    ready, _, _ = select.select([data, control], [], [], 0.1)
                    if not ready and done:
                        break
                    if time.monotonic() > deadline:
                        raise TimeoutError(command)
                    for stream in ready:
                        message, address = stream.recvfrom(65535)
                        assert address[0] == ip
                        target = packets if stream is data else reports
                        target.append((time.monotonic(), message))
            finally:
                if sender.poll() is None:
                    sender.kill()
            assert sender.wait() == 0, command
    assert packets and reports
    return packets, reports


def transport(packets, reports, limit):
    """Check RTP and the corresponding active sender's compound RTCP."""
    first, initial = packets[0]
    seq, zero, ssrc = struct.unpack_from("!HII", initial, 2)
    sizes = [0]
    result = bytearray()
    previous = 0
    for i, (when, packet) in enumerate(packets):
        flags, payload, number, stamp, who = struct.unpack_from("!BBHII", packet)
        assert (flags, payload, number, who) == (0x80, 33, (seq + i) % 65536, ssrc)
        assert 200 <= len(packet) <= limit and (len(packet) - 12) % 188 == 0
        elapsed = ((stamp - zero) % 2**32) / 90_000
        assert elapsed >= previous
        assert abs((when - first) - elapsed) < 0.15, (when - first, elapsed)
        previous = elapsed
        result.extend(packet[12:])
        sizes.append(len(result))

    names = set()
    last_count = 0
    for index, (when, packet) in enumerate(reports):
        last = index + 1 == len(reports)
        assert len(packet) == (64 if last else 56)
        flags, kind, words, who, ntp, stamp, count, octets = struct.unpack_from("!BBHIQIII", packet)
        assert (flags, kind, words, who) == (0x80, 200, 6, ssrc)
        assert ntp and abs((when - first) - ((stamp - zero) % 2**32) / 90_000) < 0.15
        assert last_count < count <= len(packets) and octets == sizes[count]
        last_count = count
        assert struct.unpack_from("!BBHIBB", packet, 28) == (0x81, 202, 6, ssrc, 1, 16)
        names.add(base64.b64decode(packet[38:54], validate=True))
        assert packet[54:56] == b"\0\0"
        if last:
            assert count == len(packets)
            assert struct.unpack_from("!BBHI", packet, 56) == (0x81, 203, 1, ssrc)
    assert len(names) == 1 and len(names.pop()) == 12
    return bytes(result)


def gstreamer(packets):
    # Frame datagrams with 16-bit lengths to preserve boundaries over stdin.
    stream = b"".join(struct.pack("!H", len(p)) + p for _, p in packets)
    return subprocess.run([
        "gst-launch-1.0", "-q", "fdsrc", "fd=0", "!",
        "application/x-rtp-stream,media=video,clock-rate=90000,encoding-name=MP2T,payload=33",
        "!", "rtpstreamdepay", "!", "rtpmp2tdepay", "!", "fdsink", "fd=1", "sync=false",
    ], check=True, input=stream, stdout=subprocess.PIPE, timeout=15).stdout


def pictures(source):
    with av.open(source) as reader:
        frames = []
        for frame in reader.decode(video=0):
            digest = hashlib.sha256(frame.to_ndarray().tobytes()).digest()
            frames.append((frame.width, frame.height, frame.format.name, digest))
        assert frames
        return frames


def slower(path):
    """Extend one second to five so at least one periodic report falls due."""
    with av.open(CLIPS / "x264.mp4") as media, av.open(path, "w") as writer:
        video = media.streams.video[0]
        stream = writer.add_stream_from_template(video)
        for packet in media.demux(video):
            if packet.size:
                packet.pts *= 5
                packet.dts *= 5
                packet.duration *= 5
                packet.stream = stream
                writer.mux(packet)


def main():
    if not __debug__:
        raise SystemExit("RTP checks require assertions. Run without -O or PYTHONOPTIMIZE.")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rmedia", type=Path)
    parser.add_argument("--gstreamer", action="store_true", help="also check rtpmp2tdepay")
    parser.add_argument("--ipv6", action="store_true", help="repeat over IPv6 loopback")
    options = parser.parse_args()
    rmedia = options.rmedia.resolve()
    with tempfile.TemporaryDirectory() as folder:
        native, slow = Path(folder) / "native.mp4", Path(folder) / "slow.mp4"
        subprocess.run([rmedia, "convert", CLIPS / "talk.mp4", native, "--video-only",
                        "h264", "--key-interval", "7"], check=True, stdout=subprocess.DEVNULL,
                       timeout=30)
        slower(slow)
        for source, limit in [
            (CLIPS / "x264.mp4", 200), (CLIPS / "talk.mp4", 1328),
            (CLIPS / "talk.frag.mp4", 400), (native, 1200), (slow, 1328),
        ]:
            expected = subprocess.run(
                [rmedia, "extract", source, "-", "--video", "--as", "ts"],
                check=True, capture_output=True, timeout=30,
            ).stdout
            original = pictures(source)
            for ip in (["127.0.0.1", "::1"] if options.ipv6 else ["127.0.0.1"]):
                packets, reports = receive(rmedia, source, ip, limit)
                movie = transport(packets, reports, limit)
                assert movie == expected
                assert source != slow or len(reports) >= 2
                if options.gstreamer:
                    assert gstreamer(packets) == movie
                assert pictures(io.BytesIO(movie)) == original
                print(f"{ip} {source.name} {len(packets)} RTP packets, {len(reports)} reports,"
                      f" {len(movie)} transport bytes, {len(original)} pictures", flush=True)


if __name__ == "__main__":
    main()
