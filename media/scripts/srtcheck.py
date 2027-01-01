#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av>=14", "numpy"]
# ///
"""Receive live SRT with FFmpeg on loopback. Check every transport byte and picture.

Also withhold selected original packets on a separate run to exercise the
listener's loss reports and recovery of a missing final packet.
"""

import argparse
from contextlib import contextmanager
import io
from pathlib import Path
import select
import socket
import struct
import subprocess
import tempfile
import time

from rtpcheck import CLIPS, pictures, slower


def hostport(address):
    host, port = address[:2]
    return f"[{host}]:{port}" if ":" in host else f"{host}:{port}"


@contextmanager
def process(command, output):
    child = subprocess.Popen(
        command, stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.PIPE,
    )
    try:
        yield child
    finally:
        if child.poll() is None:
            child.kill()
        child.communicate()


def relay(udp, caller, receiver, listener, sender, limit, drops):
    """Forward only between these two local programs, for one bounded session."""
    withheld = {}
    repairs = set()
    originals = 0
    deadline = time.monotonic() + 20
    while listener.poll() is None and time.monotonic() < deadline:
        if sender.poll() not in (None, 0):
            break
        if not select.select([udp], [], [], 0.025)[0]:
            continue
        packet, peer = udp.recvfrom(65535)
        if peer == receiver:
            udp.sendto(packet, caller)
            continue
        if peer != caller:
            continue
        sequence, message = struct.unpack_from(">II", packet)
        if sequence < 1 << 31:
            size = len(packet) - 16
            assert 0 < size <= limit and size % 188 == 0, (size, limit)
            assert message >> 27 == 0b11000, "expected one complete clear live message"
            repeated = bool(message & (1 << 26))
            if repeated:
                if sequence in withheld:
                    # A repair must keep the original timestamp and payload.
                    original = withheld[sequence]
                    assert packet[:4] == original[:4]
                    assert (message ^ (1 << 26)) == int.from_bytes(original[4:8], "big")
                    assert packet[8:] == original[8:]
                    repairs.add(sequence)
            else:
                originals += 1
                if originals in drops:
                    withheld[sequence] = packet
                    continue
        udp.sendto(packet, receiver)
    if time.monotonic() >= deadline:
        raise TimeoutError("SRT delivery exceeded 20 seconds")
    return originals, withheld, repairs


def receive(rmedia, source, ip, payload_bytes, drops):
    family = socket.AF_INET6 if ":" in ip else socket.AF_INET
    with socket.socket(family, socket.SOCK_DGRAM) as udp, tempfile.TemporaryFile() as stream:
        udp.bind((ip, 0))
        send = [
            rmedia, "srt", source, hostport(udp.getsockname()), "--video",
            "--latency-ms", "150", "--stream-id", "studio/🎙",
            "--payload-bytes", str(payload_bytes),
        ]
        with process(send, subprocess.PIPE) as sender:
            # Wait for the caller to own its endpoint before choosing the
            # listener port. This also exercises the induction retry.
            if not select.select([udp], [], [], 5)[0]:
                raise TimeoutError("no SRT induction on loopback")
            first, caller = udp.recvfrom(65535)
            assert caller[0] == ip and len(first) == 64 and first[:4] == b"\x80\0\0\0"
            with socket.socket(family, socket.SOCK_DGRAM) as choice:
                choice.bind((ip, 0))
                receiver = choice.getsockname()
            listen = [
                "ffmpeg", "-nostdin", "-v", "error", "-f", "data",
                "-i", f"srt://{hostport(receiver)}?mode=listener&latency=220000",
                "-map", "0:0", "-c", "copy", "-f", "data", "pipe:1",
            ]
            with process(listen, stream) as listener:
                count, lost, repaired = relay(
                    udp, caller, receiver, listener, sender, payload_bytes, drops,
                )
                summary, error = sender.communicate(timeout=4)
                assert sender.returncode == 0, error.decode(errors="replace")
                assert b"negotiated latency 220 ms" in summary, summary
                assert f"sent {count} messages,".encode() in summary, summary
                _, log = listener.communicate(timeout=4)
                # FFmpeg can report EIO on a clean SRT shutdown.
                assert listener.returncode == 0, log.decode(errors="replace")
                assert b"aligned to 4 bytes" not in log, log
                assert len(lost) == len(drops) and repaired == lost.keys(), (lost.keys(), repaired)
        stream.seek(0)
        return stream.read(), count


def main():
    if not __debug__:
        raise SystemExit("SRT checks require assertions. Run without -O or PYTHONOPTIMIZE.")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rmedia", type=Path)
    parser.add_argument("--ipv6", action="store_true", help="also check IPv6 loopback")
    args = parser.parse_args()
    rmedia = args.rmedia.resolve()
    addresses = ["127.0.0.1", "::1"] if args.ipv6 else ["127.0.0.1"]
    with tempfile.TemporaryDirectory() as folder:
        long = Path(folder) / "slow.mp4"
        slower(long)
        for source, limit in (
            (CLIPS / "talk.mp4", 1316), (CLIPS / "talk.frag.mp4", 940),
            (CLIPS / "x264.mp4", 188), (long, 1316),
        ):
            reference = subprocess.run(
                [rmedia, "extract", source, "-", "--video", "--as", "ts"],
                check=True, capture_output=True, timeout=15,
            ).stdout
            frames = pictures(source)
            assert reference and len(reference) % 188 == 0
            drops = {1, 4, 5, len(reference) // 188} if limit == 188 else set()
            for ip in addresses:
                data, count = receive(rmedia, source, ip, limit, drops)
                if drops:
                    assert count == len(reference) // 188 and count in drops, count
                assert data == reference, (source, len(data), len(reference))
                assert pictures(io.BytesIO(data)) == frames, source
                print(f"{ip}  {source.name}  {count} messages  {len(drops)} withheld  "
                      f"{len(data)} bytes  {len(frames)} pictures", flush=True)


if __name__ == "__main__":
    main()
