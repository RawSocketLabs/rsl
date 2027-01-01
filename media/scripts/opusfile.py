#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av", "numpy"]
# ///
"""Check complete Ogg Opus streams produced by the release rmedia executable.

Uses synthetic PCM only. FFmpeg with libopus and PyAV read the actual Ogg
pages, apply pre-skip and end trimming, and decode through the last packet.
Compare timing and channel levels to the original signal on the output clock.
"""

from argparse import ArgumentParser
from concurrent.futures import ThreadPoolExecutor
from fractions import Fraction
from io import BytesIO
from pathlib import Path
from struct import unpack
from subprocess import run
import wave

import av
import numpy as np

RATE = 48_000
DELAY = 120
BLOCK = 960


def require(condition, message):
    if not condition:
        raise ValueError(message)


def pipe(command, data):
    result = run(command, input=data, capture_output=True, timeout=30)
    if result.returncode:
        raise ValueError(f"{command}: {result.stderr.decode(errors='replace')}")
    return result.stdout


def signal(rate, count, channels):
    t = np.arange(count) / rate
    return np.stack([0.375 * np.sin(2 * np.pi * hz * t) for hz in (373, 887)[:channels]], axis=1)


def source(rate, count, channels, bits):
    samples = np.rint(signal(rate, count, channels) * (1 << (bits - 1))).astype("<i4")
    if bits == 8:
        samples += 128
    pcm = samples.view("u1").reshape(-1, 4)[:, : bits // 8]
    data = BytesIO()
    with wave.open(data, "wb") as out:
        out.setnchannels(channels)
        out.setsampwidth(bits // 8)
        out.setframerate(rate)
        out.writeframes(pcm.tobytes())
    return data.getvalue()


def inspect(data, rate, count, channels, bitrate):
    with av.open(BytesIO(data)) as file:
        (stream,) = file.streams
        require(stream.codec_context.name in ("opus", "libopus"), stream.codec_context.name)
        require(stream.time_base == Fraction(1, RATE), stream.time_base)
        head = unpack("<8sBBHIhB", stream.codec_context.extradata)
        require(head == (b"OpusHead", 1, channels, DELAY, rate, 0, 0), head)
        packets = [p for p in file.demux(stream) if p.size]
        total = (count + DELAY + BLOCK - 1) // BLOCK
        require(len(packets) == total, (len(packets), total))
        for i, packet in enumerate(packets):
            pts = i * BLOCK - DELAY
            expected = pts, min(BLOCK, count - pts), bitrate // 400
            actual = packet.pts, packet.duration, packet.size
            require(actual == expected, (i, actual, expected))
    return total


def decode(data, count, channels):
    with av.open(BytesIO(data)) as file:
        frames = []
        position = 0
        for frame in file.decode(audio=0):
            require(frame.pts * frame.time_base == Fraction(position, RATE), (frame.pts, position))
            require(frame.sample_rate == RATE, frame.sample_rate)
            pcm = frame.to_ndarray()
            if pcm.dtype == np.int16:
                pcm = pcm.astype(np.float32) / 32768
            frames.append(pcm.T if frame.format.is_planar else pcm.reshape(-1, channels))
            position += frame.samples
        require(position == count, ("PyAV", position, count))
        pyav = np.concatenate(frames)

    command = ["ffmpeg", "-v", "error", "-xerror", "-c:a", "libopus", "-i", "-", "-f", "f32le", "-"]
    decoded = np.frombuffer(pipe(command, data), dtype="<f4").reshape(-1, channels)
    require(decoded.shape == (count, channels), ("libopus", decoded.shape, count, channels))
    require(pyav.shape == decoded.shape, ("PyAV", pyav.shape, decoded.shape))
    delta = np.max(np.abs(pyav - decoded))
    require(delta < 0.001, ("decoder difference", delta))
    return decoded


def check(binary, case):
    rate, length, channels, bits, bitrate = case
    command = [binary, "convert", "-", "-", "--as", "opus"]
    if bitrate:
        command += ["--bitrate", str(bitrate)]
    try:
        data = pipe(command, source(rate, length, channels, bits))
        count = max(1, (length * RATE + rate // 2) // rate)
        packets = inspect(data, rate, count, channels, bitrate or channels * 64_000)
        decoded = decode(data, count, channels)
        if count >= RATE // 10:
            # Ignore the ends of the recording when measuring steady tones.
            expected = signal(RATE, count, channels)
            error = (decoded - expected)[BLOCK:-BLOCK]
            rms = np.sqrt(np.mean(error**2, axis=0))
            require(np.all(rms < 0.05), ("tone error", rms))
        return packets, count * channels
    except Exception as error:
        raise ValueError(f"{case}: {error}") from error


def cases():
    for channels in [1, 2]:
        for count in [1, 839, 840, 841, 959, 960, 961, 47_880, 47_881, 48_000, 96_003]:
            yield RATE, count, channels, 16, None
        for size in [254, 255, 256, 510, 1020, 1275]:
            # An exact multiple of 255 needs a terminating lace, even at EOS.
            per_page = min(50, 255 // (size // 255 + 1))
            for extra in [0, 1]:
                yield RATE, per_page * BLOCK - DELAY + extra, channels, 24, size * 400
        for rate in [8_000, 11_025, 16_000, 22_050, 32_000, 44_100, 47_999, 48_001,
                     88_200, 96_000, 176_400, 192_000, 383_999, 384_000]:
            for bits in [8, 16, 24, 32]:
                yield rate, rate // 5 + 1, channels, bits, None
        for rate, length in [(8_000, 1), (32_000, 101), (96_000, 3), (384_000, 1)]:
            yield rate, length, channels, 16, channels * 24_000


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("rmedia", type=Path)
    args = parser.parse_args()
    binary = args.rmedia.resolve(strict=True)
    with ThreadPoolExecutor(max_workers=4) as pool:
        results = list(pool.map(lambda case: check(binary, case), cases()))
    packets, samples = map(sum, zip(*results))
    print(f"{len(results)} Ogg Opus files, {packets} packets, {samples} decoded samples")


if __name__ == "__main__":
    main()
