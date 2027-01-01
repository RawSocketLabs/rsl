#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av>=14", "numpy"]
# ///
"""Receive rmedia's MP2T or H.264 RTP and RTCP on a pair of loopback UDP ports.

Compare transport bytes or reassembled pictures with extract and decoded pixels with the source.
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


def receive(rmedia, source, ip, limit, direct=False):
    packets, reports = [], []
    with listen(ip) as (data, control):
        port = data.getsockname()[1]
        host = f"[{ip}]" if ":" in ip else ip
        command = [rmedia, "rtp", source, f"{host}:{port}", "--video",
                   "--datagram-bytes", str(limit)]
        if direct:
            command.append("--h264")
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

    check_reports(packets, reports, zero)
    return bytes(result)


def check_reports(packets, reports, zero):
    """Check the active sender's clock, cumulative counts and final BYE."""
    first, initial = packets[0]
    ssrc, = struct.unpack_from("!I", initial, 8)
    sizes = [0]
    for _, packet in packets:
        sizes.append(sizes[-1] + len(packet) - 12)
    names = set()
    last_count = 0
    previous = None
    for index, (when, packet) in enumerate(reports):
        last = index + 1 == len(reports)
        assert len(packet) == (64 if last else 56)
        flags, kind, words, who, ntp, stamp, count, octets = struct.unpack_from("!BBHIQIII", packet)
        assert (flags, kind, words, who) == (0x80, 200, 6, ssrc)
        assert ntp and abs((when - first) - ((stamp - zero) % 2**32) / 90_000) < 0.15
        if previous is not None:
            last_ntp, last_stamp = previous
            wall = ((ntp - last_ntp) % 2**64) / 2**32
            media = ((stamp - last_stamp) % 2**32) / 90_000
            assert wall > 0 and media > 0 and abs(wall - media) < 0.15, (wall, media)
        previous = ntp, stamp

        # These fixtures all have continuous media between reports.
        assert last_count < count <= len(packets) and octets == sizes[count]
        # Reports can race the media socket, but only within capture jitter.
        assert packets[count - 1][0] <= when + 0.15
        if count < len(packets):
            assert packets[count][0] >= when - 0.15
        last_count = count
        assert struct.unpack_from("!BBHIBB", packet, 28) == (0x81, 202, 6, ssrc, 1, 16)
        names.add(base64.b64decode(packet[38:54], validate=True))
        assert packet[54:56] == b"\0\0"
        if last:
            assert count == len(packets)
            assert struct.unpack_from("!BBHI", packet, 56) == (0x81, 203, 1, ssrc)
    assert len(names) == 1 and len(names.pop()) == 12


def h264(packets, reports, limit, reference):
    """Compare every marker, sampling instant and reconstructed access unit with FFmpeg's PES output."""
    with av.open(io.BytesIO(reference), format="mpegts") as reader:
        pictures = [(p.pts, p.dts, bytes(p)) for p in reader.demux(video=0) if p.size]
    first, initial = packets[0]
    seq, stamp, ssrc = struct.unpack_from("!HII", initial, 2)
    origin = pictures[0][1]
    zero = (stamp - (pictures[0][0] - origin)) % 2**32
    result = bytearray()
    start_code = b"\0\0\0\1"
    units = []
    fragment = None
    index = 0
    for i, (when, packet) in enumerate(packets):
        flags, payload, number, stamp, who = struct.unpack_from("!BBHII", packet)
        assert (flags, payload & 127, number, who) == (0x80, 96, (seq + i) % 65536, ssrc)
        assert 13 <= len(packet) <= limit
        pts, dts, expected = pictures[index]
        assert stamp == (zero + pts - origin) % 2**32
        assert abs((when - first) - (dts - origin) / 90_000) < 0.15
        nal = packet[12:]
        kind = nal[0] & 31
        if kind == 28:
            assert len(nal) >= 3 and not nal[1] & 32
            assert 1 <= nal[1] & 31 <= 23
            header = (nal[0] & 224) | (nal[1] & 31)
            if nal[1] & 128:
                assert fragment is None and not nal[1] & 64
                fragment = bytearray([header])
            assert fragment is not None and header == fragment[0]
            fragment.extend(nal[2:])
            if nal[1] & 64:
                units.append(bytes(fragment))
                fragment = None
        else:
            assert 1 <= kind <= 23 and fragment is None
            units.append(nal)
        if payload & 128:
            # The reference writer prefixes each unit with a four-byte start code.
            # Compare boundaries too, so joining two units in one payload fails.
            assert fragment is None and expected.startswith(start_code)
            assert units == expected.split(start_code)[1:], (index, [len(unit) for unit in units])
            for unit in units:
                result.extend(start_code)
                result.extend(unit)
            units.clear()
            index += 1
    assert index == len(pictures) and not units and fragment is None
    check_reports(packets, reports, zero)
    return bytes(result)


def gstreamer(packets, direct):
    # Frame datagrams with 16-bit lengths to preserve boundaries over stdin.
    stream = b"".join(struct.pack("!H", len(p)) + p for _, p in packets)
    if direct:
        mapping = "encoding-name=H264,payload=96,packetization-mode=(string)1"
        depay = ["rtph264depay", "!", "video/x-h264,stream-format=byte-stream,alignment=au"]
    else:
        mapping = "encoding-name=MP2T,payload=33"
        depay = ["rtpmp2tdepay"]
    return subprocess.run([
        "gst-launch-1.0", "-q", "fdsrc", "fd=0", "!",
        f"application/x-rtp-stream,media=video,clock-rate=90000,{mapping}",
        "!", "rtpstreamdepay", "!", *depay, "!", "fdsink", "fd=1", "sync=false",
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
    parser.add_argument("--h264", action="store_true", help="check direct H.264 instead of MP2T")
    parser.add_argument("--gstreamer", action="store_true", help="also check GStreamer depayloading")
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
                packets, reports = receive(rmedia, source, ip, limit, options.h264)
                if options.h264:
                    movie = h264(packets, reports, limit, expected)
                    kind = "Annex B"
                else:
                    movie = transport(packets, reports, limit)
                    assert movie == expected
                    kind = "transport"
                assert source != slow or len(reports) >= 2
                if options.gstreamer:
                    assert gstreamer(packets, options.h264) == movie
                assert pictures(io.BytesIO(movie)) == original
                print(f"{ip} {source.name} {len(packets)} RTP packets, {len(reports)} reports,"
                      f" {len(movie)} {kind} bytes, {len(original)} pictures", flush=True)


if __name__ == "__main__":
    main()
