#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av>=14", "numpy"]
# ///
"""Receive rmedia's MP2T, H.264, AAC or Opus RTP and RTCP on a pair of loopback UDP ports.

Compare transport bytes, reassembled pictures or complete audio packets and decoded media.
Optionally feed the collected RTP datagrams through GStreamer's depayloader.
"""

import argparse
import base64
from contextlib import contextmanager
from fractions import Fraction
import hashlib
import io
from pathlib import Path
import select
import socket
import struct
import subprocess
import tempfile
import time
import wave

import av
import numpy as np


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


def receive(rmedia, source, ip, limit, *flags):
    packets, reports = [], []
    with listen(ip) as (data, control):
        port = data.getsockname()[1]
        host = f"[{ip}]" if ":" in ip else ip
        command = [rmedia, "rtp", source, f"{host}:{port}", *flags,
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

    check_reports(packets, reports, zero, 90_000)
    return bytes(result)


def check_reports(packets, reports, zero, rate):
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
        assert ntp and abs((when - first) - ((stamp - zero) % 2**32) / rate) < 0.15
        if previous is not None:
            last_ntp, last_stamp = previous
            wall = ((ntp - last_ntp) % 2**64) / 2**32
            media = ((stamp - last_stamp) % 2**32) / rate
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
    check_reports(packets, reports, zero, 90_000)
    return bytes(result)


def gstreamer(packets, encoding, aac=None):
    # Frame datagrams with 16-bit lengths to preserve boundaries over stdin.
    stream = b"".join(struct.pack("!H", len(p)) + p for _, p in packets)
    media = "video,clock-rate=90000"
    if encoding == "OPUS":
        media = "audio,clock-rate=48000"
        mapping = "encoding-name=OPUS,payload=111"
        depay = ["rtpopusdepay"]
    elif encoding == "MPEG4-GENERIC":
        rate, count, config = aac
        media = f"audio,clock-rate={rate}"
        mapping = (f"encoding-name=MPEG4-GENERIC,payload=97,encoding-params=(string){count},"
                   f"streamtype=(string)5,mode=(string)AAC-hbr,config=(string){config.hex()},"
                   "sizelength=(string)13,indexlength=(string)3,indexdeltalength=(string)3,"
                   "constantduration=(string)1024,profile-level-id=(string)41")
        depay = ["rtpmp4gdepay"]
    elif encoding == "H264":
        mapping = "encoding-name=H264,payload=96,packetization-mode=(string)1"
        depay = ["rtph264depay", "!", "video/x-h264,stream-format=byte-stream,alignment=au"]
    else:
        mapping = "encoding-name=MP2T,payload=33"
        depay = ["rtpmp2tdepay"]
    return subprocess.run([
        "gst-launch-1.0", "-q", "fdsrc", "fd=0", "!",
        f"application/x-rtp-stream,media={media},{mapping}",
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


def variable_opus(path):
    """Alternate 20 ms and 40 ms packets without either file trim."""
    with av.open(CLIPS / "talk.opus") as reader, av.open(path, "w", format="ogg") as writer:
        audio = reader.streams.audio[0]
        first = next(packet for packet in reader.demux(audio) if packet.size)
        data = bytes(first)
        assert first.duration == 960 and data[0] & 3 == 0
        stream = writer.add_stream_from_template(audio)
        head = audio.codec_context.extradata
        stream.codec_context.extradata = head[:10] + b"\0\0" + head[12:]
        offset = 0
        for frames in [1, 2] * 6:
            # Opus framing code 1 carries two equal-sized frames.
            packet = av.Packet(bytes([data[0] | (frames - 1)]) + data[1:] * frames)
            packet.stream = stream
            packet.time_base = audio.time_base
            packet.pts = packet.dts = offset
            packet.duration = frames * 960
            writer.mux(packet)
            offset += frames * 960


def stereo_opus(rmedia, path):
    """Encode independent channels and run long enough for periodic RTCP."""
    wav = path.with_suffix(".wav")
    samples = np.random.default_rng(12).integers(-6000, 6000, (4 * 48_000 + 317, 2), dtype=np.int16)
    with wave.open(str(wav), "wb") as output:
        output.setparams((2, 2, 48_000, 0, "NONE", ""))
        output.writeframes(samples.tobytes())
    subprocess.run([rmedia, "convert", wav, path, "--bitrate", "96k"], check=True,
                   stdout=subprocess.DEVNULL, timeout=30)


def channels(frame, rate):
    """One row per channel, regardless of the decoder's storage layout."""
    assert frame.sample_rate == rate
    data = frame.to_ndarray()
    return data if frame.format.is_planar else data.reshape(frame.samples, -1).T


def opus(packets, reports, limit, expected, head, heard):
    """Check every encoded sample interval and compare audible PCM with file decoding."""
    first, initial = packets[0]
    seq, zero, ssrc = struct.unpack_from("!HII", initial, 2)
    decoder = av.CodecContext.create("opus", "r")
    decoder.extradata = head[:10] + b"\0\0" + head[12:]
    decoder.sample_rate = 48_000
    decoder.layout = "mono" if head[9] == 1 else "stereo"
    decoded = []
    samples = 0
    for i, ((when, packet), payload) in enumerate(zip(packets, expected, strict=True)):
        fields = struct.unpack_from("!BBHII", packet)
        assert fields == (0x80, 111, (seq + i) % 65536, (zero + samples) % 2**32, ssrc)
        assert len(packet) <= limit and packet[12:] == payload
        assert abs(when - first - samples / 48_000) < 0.15
        frame, = decoder.decode(av.Packet(packet[12:]))
        decoded.append(channels(frame, 48_000))
        samples += frame.samples
    check_reports(packets, reports, zero, 48_000)
    skip, = struct.unpack_from("<H", head, 10)
    end = skip + heard.shape[1]
    assert samples >= end
    assert np.array_equal(np.concatenate(decoded, axis=1)[:, skip:end], heard)
    return skip, samples - end


def check_opus(rmedia, folder, addresses, gst):
    variable = folder / "variable.opus"
    stereo = folder / "stereo.opus"
    variable_opus(variable)
    stereo_opus(rmedia, stereo)
    for source, audible in [(CLIPS / "talk.opus", 96_000), (variable, 17_280), (stereo, 192_317)]:
        with av.open(source) as reader:
            head = reader.streams.audio[0].codec_context.extradata
            expected = [bytes(p) for p in reader.demux(audio=0) if p.size]
        with av.open(source) as reader:
            heard = np.concatenate([channels(f, 48_000) for f in reader.decode(audio=0)], axis=1)
        assert heard.shape == (head[9], audible)
        limit = 12 + max(map(len, expected))
        flags = ["--opus"] if source == variable else ["--opus", "--include-trimmed"]
        for ip in addresses:
            destination = f"[{ip}]:5004" if ":" in ip else f"{ip}:5004"
            description = subprocess.check_output([
                rmedia, "rtp", source, destination, "--opus", "--plan", "--sdp",
                "--datagram-bytes", str(limit),
            ], timeout=15).decode().split("\r\n")
            assert "m=audio 5004 RTP/AVP 111" in description
            assert "a=rtpmap:111 opus/48000/2" in description
            coded = int(any(payload[0] & 4 for payload in expected))
            assert coded == int(source == stereo)
            assert f"a=fmtp:111 sprop-stereo={coded};stereo={coded}" in description
            packets, reports = receive(rmedia, source, ip, limit, *flags)
            skip, tail = opus(packets, reports, limit, expected, head, heard)
            if source == variable:
                assert (skip, tail) == (0, 0)
            else:
                assert skip and tail
            if source == stereo:
                assert len(reports) >= 2 and heard.shape[0] == 2
            if gst:
                assert gstreamer(packets, "OPUS") == b"".join(expected)
            print(f"{ip} {source.name} {len(packets)} RTP packets, {len(reports)} reports,"
                  f" {skip}+{tail} hidden, {heard.shape[1]} audible samples per channel", flush=True)


def make_aac(path, rate, channels, seconds):
    """Write a deterministic two-level signal with a known presentation duration."""
    length = rate * seconds
    with av.open(path, "w", format="mp4", options={"movie_timescale":str(rate)}) as writer:
        stream = writer.add_stream("aac", rate=rate)
        stream.codec_context.layout = "mono" if channels == 1 else "stereo"
        stream.codec_context.bit_rate = channels * 64_000
        for i in range(0, length, 1024):
            tick = np.arange(i, min(i + 1024, length))
            data = np.array([np.where(tick % (97 + j * 6) < 31, 0.125, -0.0625)
                             for j in range(channels)], dtype=np.float32)
            frame = av.AudioFrame.from_ndarray(data, format="fltp", layout=stream.codec_context.layout.name)
            frame.sample_rate = rate
            frame.pts = i
            frame.time_base = Fraction(1, rate)
            for p in stream.encode(frame):
                writer.mux(p)
        for p in stream.encode():
            writer.mux(p)


def check_aac(rmedia, folder, addresses, gst):
    # Four seconds exposes a 48 kHz clock on a 44.1 kHz track even with
    # 150 ms of scheduling jitter. It also spans the first report interval.
    sources = [(CLIPS / "talk.mp4", 48_000, 1, 2)]
    for rate, count, seconds in [(44_100, 2, 4), (48_000, 2, 1), (44_100, 1, 1)]:
        path = folder / f"test-{rate}-{count}.mp4"
        make_aac(path, rate, count, seconds)
        sources.append((path, rate, count, seconds))
    for source, rate, count, seconds in sources:
        with av.open(source) as reader:
            audio = reader.streams.audio[0]
            codec = audio.codec_context
            config = codec.extradata
            assert (codec.sample_rate, codec.channels) == (rate, count)
            assert audio.duration == seconds * rate
            assert audio.time_base == Fraction(1, rate)
            audible = audio.duration
            original = [(packet.pts, bytes(packet)) for packet in reader.demux(audio) if packet.size]
        with av.open(source) as reader:
            played = np.concatenate([channels(f, rate) for f in reader.decode(audio=0)], axis=1)
        skip = -original[0][0]
        tail = len(original) * 1024 - skip - audible
        assert skip > 0 and tail > 0 and played.shape[1] >= audible
        limit = 16 + max(len(data) for _, data in original)
        for ip in addresses:
            address = f"[{ip}]:5004" if ":" in ip else f"{ip}:5004"
            args = [rmedia, "rtp", source, address, "--aac", "--plan", "--datagram-bytes", str(limit)]
            summary = subprocess.check_output(args, timeout=15).decode()
            assert f"MP4 hides {skip} leading and {tail} trailing samples per channel" in summary
            assert "sending requires --include-trimmed" in summary
            description = subprocess.check_output([*args, "--sdp"], timeout=15).decode().split("\r\n")
            assert "m=audio 5004 RTP/AVP 97" in description
            assert f"a=rtpmap:97 MPEG4-GENERIC/{rate}/{count}" in description
            assert ("a=fmtp:97 streamtype=5;profile-level-id=41;mode=AAC-hbr;"
                    f"config={config.hex().upper()};sizeLength=13;indexLength=3;"
                    "indexDeltaLength=3;constantDuration=1024") in description
            packets, reports = receive(rmedia, source, ip, limit, "--aac", "--include-trimmed")
            first, initial = packets[0]
            seq, zero, ssrc = struct.unpack_from("!HII", initial, 2)
            decoder = av.CodecContext.create("aac", "r")
            decoder.extradata = config
            decoded = []
            for i, ((when, packet), (pts, data)) in enumerate(zip(packets, original, strict=True)):
                samples = pts + skip
                assert samples == i * 1024
                assert abs(when - first - samples / rate) < 0.15
                assert struct.unpack_from("!BBHIIHH", packet) == (
                    0x80, 0x80 | 97, (seq + i) % 65536, (zero + samples) % 2**32,
                    ssrc, 16, len(data) << 3,
                )
                assert len(packet) <= limit and packet[16:] == data
                frame, = decoder.decode(av.Packet(packet[16:]))
                assert frame.samples == 1024
                decoded.append(channels(frame, rate))
            if seconds >= 4:
                assert len(reports) >= 2
            check_reports(packets, reports, zero, rate)
            sound = np.concatenate(decoded, axis=1)
            assert sound.shape == (count, len(original) * 1024)
            assert np.array_equal(sound[:, skip:skip + audible], played[:, :audible])
            if gst:
                raw = gstreamer(packets, "MPEG4-GENERIC", (rate, count, config))
                assert raw == b"".join(data for _, data in original)
            print(f"{ip} {source.name} {len(packets)} AAC frames, {len(reports)} reports,"
                  f" {skip}+{tail} hidden, {audible} audible samples per channel", flush=True)


def main():
    if not __debug__:
        raise SystemExit("RTP checks require assertions. Run without -O or PYTHONOPTIMIZE.")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rmedia", type=Path)
    encoding = parser.add_mutually_exclusive_group()
    encoding.add_argument("--h264", action="store_true", help="check direct H.264 instead of MP2T")
    encoding.add_argument("--aac", action="store_true", help="check AAC-LC audio instead of video")
    encoding.add_argument("--opus", action="store_true", help="check Opus audio instead of video")
    parser.add_argument("--gstreamer", action="store_true", help="also check GStreamer depayloading")
    parser.add_argument("--ipv6", action="store_true", help="repeat over IPv6 loopback")
    options = parser.parse_args()
    rmedia = options.rmedia.resolve()
    addresses = ["127.0.0.1", "::1"] if options.ipv6 else ["127.0.0.1"]
    with tempfile.TemporaryDirectory() as folder:
        if options.aac:
            check_aac(rmedia, Path(folder), addresses, options.gstreamer)
            return
        if options.opus:
            check_opus(rmedia, Path(folder), addresses, options.gstreamer)
            return
        flags = ["--video", "--h264"] if options.h264 else ["--video"]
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
            for ip in addresses:
                packets, reports = receive(rmedia, source, ip, limit, *flags)
                if options.h264:
                    movie = h264(packets, reports, limit, expected)
                    kind = "Annex B"
                else:
                    movie = transport(packets, reports, limit)
                    assert movie == expected
                    kind = "transport"
                assert source != slow or len(reports) >= 2
                if options.gstreamer:
                    assert gstreamer(packets, "H264" if options.h264 else "MP2T") == movie
                assert pictures(io.BytesIO(movie)) == original
                print(f"{ip} {source.name} {len(packets)} RTP packets, {len(reports)} reports,"
                      f" {len(movie)} {kind} bytes, {len(original)} pictures", flush=True)


if __name__ == "__main__":
    main()
