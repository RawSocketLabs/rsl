#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy"]
# ///
"""Check the Rust Opus encoder with the installed libopus and the Rust decoder.

Build the release examples for media-opus and pass their directory. Add
--all-rates for every packet size and --quality for the synthetic comparison.
The sample counts include 120 samples of lookahead and final padding.
The quality run also checks minimum SNR on selected signals at the defaults.
"""

from argparse import ArgumentParser
from concurrent.futures import ThreadPoolExecutor
from ctypes import byref, c_char_p, c_int, create_string_buffer
from io import BytesIO
from pathlib import Path
from struct import unpack
from subprocess import run
from tempfile import TemporaryDirectory

import numpy as np

from opuscheck import Decoder, LOW_DELAY, RATE, SET_BITRATE, opus

BLOCK = 960
DELAY = 120
SET_VBR, GET_LOOKAHEAD = 4006, 4027


def padded(sound):
    """Interleaved little-endian f32 blocks, including the last overlap."""
    tail = DELAY + (-len(sound) - DELAY) % BLOCK
    return np.ascontiguousarray(np.pad(sound, ((0, tail), (0, 0))), dtype="<f4")


def check(examples, folder, sound, rate):
    channels = sound.shape[1]
    layout = "mono" if channels == 1 else "stereo"
    data = padded(sound)
    args = [examples / "pcm_to_opus", layout, str(rate)]
    encoded = run(args, input=data.tobytes(), capture_output=True, check=True).stdout
    reader = BytesIO(encoded)
    decoder = Decoder(channels)
    expected = np.empty_like(data)
    for number, block in enumerate(expected.reshape(-1, BLOCK * channels)):
        size, state = unpack(">II", reader.read(8))
        if size != rate // 400:
            raise ValueError(f"packet {number} has {size} bytes at {rate} bit/s")
        packet = reader.read(size)
        if len(packet) != size:
            raise ValueError(f"short packet {number}")
        samples, actual = decoder.decode(packet)
        if actual != state:
            raise ValueError(f"{layout} {rate} packet {number} range {actual} differs from {state}")
        block[:] = np.frombuffer(samples, dtype=np.float32)
    if reader.read():
        raise ValueError("trailing bytes after the last packet")

    # Also check decoder agreement on raw bits, which leave the range unchanged.
    test = folder / f"{layout}-{rate}.bit"
    test.write_bytes(encoded)
    args = [examples / "opus_to_pcm", test, layout]
    result = run(args, capture_output=True, check=True)
    ours = np.frombuffer(result.stdout, dtype="<f4").reshape(expected.shape)
    if not np.isfinite(ours).all() or not np.isfinite(expected).all():
        raise ValueError(f"non-finite output at {rate} bit/s")
    maximum = np.max(np.abs(ours - expected))
    if maximum > 5e-5 * max(0.001, np.max(np.abs(expected))):
        raise ValueError(f"{layout} {rate} maximum decoder disagreement {maximum}")
    return expected[DELAY:DELAY + len(sound)]


def reference(sound, rate):
    """Use the same fixed packet size and the 120-sample low-delay mode."""
    channels = sound.shape[1]
    encoder = opus.opus_encoder_create(RATE, channels, LOW_DELAY, byref(c_int()))
    if not encoder:
        raise RuntimeError("libopus encoder creation failed")
    try:
        for option, value in ((SET_BITRATE, rate), (SET_VBR, 0)):
            if opus.opus_encoder_ctl(encoder, option, c_int(value)):
                raise ValueError((option, value))
        skip = c_int()
        if opus.opus_encoder_ctl(encoder, GET_LOOKAHEAD, byref(skip)) or skip.value != DELAY:
            raise ValueError("unexpected libopus lookahead")
        decoder = Decoder(channels)
        data = padded(sound)
        result = np.empty_like(data)
        out = create_string_buffer(1276)
        for at in range(0, len(data), BLOCK):
            block = data[at:at + BLOCK].astype(np.float32, copy=False)
            size = opus.opus_encode_float(encoder, block.ctypes.data, BLOCK, out, len(out))
            if size != rate // 400:
                raise ValueError(f"libopus packet has {size} bytes at {rate} bit/s")
            samples, _ = decoder.decode(out.raw[:size])
            result[at:at + BLOCK] = np.frombuffer(samples, dtype=np.float32).reshape(BLOCK, channels)
        return result[DELAY:DELAY + len(sound)]
    finally:
        opus.opus_encoder_destroy(encoder)


def stress(channels, size):
    """Quiet tails, hard clipping limits, transients and a silent channel."""
    rng = np.random.default_rng(31337 + 2000 * channels + size)
    t = np.arange(BLOCK) / RATE
    data = np.zeros((8, BLOCK, channels), dtype=np.float32)
    data[0] = rng.uniform(-1, 1, (BLOCK, channels))
    data[1, :, 0] = np.sin(2 * np.pi * (1000 + (size * 853) % 18500) * t)
    data[2, :, 0] = rng.uniform(-0.5, 0.5, BLOCK)
    data[2, :, -1] = -data[2, :, 0]
    data[3] = rng.uniform(-1e-35, 1e-35, (BLOCK, channels))
    data[4] = (-1) ** np.arange(BLOCK)[:, None]
    data[5, :, 0] = 0.75
    data[6, size % BLOCK, -1] = -1
    data[7, -1, 0] = 1
    return data.reshape(-1, channels)


def signals():
    t = np.arange(RATE // 2) / RATE
    tone = np.sin(2 * np.pi * t * 440) * 0.6
    other = np.sin(2 * np.pi * t * 552) * 0.35
    sweep = np.sin(2 * np.pi * t * (300 + 13000 * t)) * 0.6
    noise = np.random.default_rng(42).uniform(-0.5, 0.5, len(t))
    clicks = np.zeros_like(t)
    clicks[::1207] = 0.85
    yield "tone", [tone]
    yield "sweep", [sweep]
    yield "noise", [noise]
    yield "clicks", [clicks]
    yield "separate", [tone, other]
    yield "clicks-tone", [clicks, tone]
    yield "right-only", [np.zeros_like(tone), tone]
    yield "opposite", [tone, -tone]
    yield "identical", [sweep, sweep]
    yield "mixed", [0.5 * (tone + sweep), 0.5 * (other + noise)]


def snr(sound, decoded):
    energy = np.sum(sound * sound, dtype=np.float64)
    error = np.sum((sound - decoded) ** 2, dtype=np.float64)
    return 10 * np.log10(energy / error)


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("examples", type=Path)
    parser.add_argument("--all-rates", action="store_true")
    parser.add_argument("--quality", action="store_true")
    args = parser.parse_args()
    opus.opus_get_version_string.restype = c_char_p
    print(opus.opus_get_version_string().decode())
    with TemporaryDirectory() as directory:
        folder = Path(directory)

        def verify(case):
            channels, size = case
            data = stress(channels, size)
            check(args.examples, folder, data, size * 400)
            frames = len(padded(data))
            return frames // BLOCK, frames * channels

        cases = []
        for channels in (1, 2):
            sizes = range(60 * channels, 1276) if args.all_rates else (60 * channels, 160 * channels, 255, 510, 1275)
            cases.extend((channels, size) for size in sizes)
        with ThreadPoolExecutor(max_workers=6) as pool:
            packets, samples = zip(*pool.map(verify, cases))
        print(f"{len(cases)} streams, {sum(packets)} packet ranges and {sum(samples)} decoded samples checked")
        if args.quality:
            print("signal channels bits/s Rust_SNR_dB libopus_SNR_dB")
            floors = {"tone": 40, "sweep": 27, "clicks": 6, "separate": 40, "mixed": 8}
            for name, planes in signals():
                data = np.array(planes, dtype=np.float32).T
                for per_channel in (24000, 32000, 48000, 64000, 96000, 128000):
                    rate = per_channel * len(planes)
                    ours = check(args.examples, folder, data, rate)
                    theirs = reference(data, rate)
                    score = snr(data, ours)
                    print(name, len(planes), rate, f"{score:.2f}", f"{snr(data, theirs):.2f}")
                    if per_channel == 64000 and name in floors and score < floors[name]:
                        raise ValueError(f"{name} at {rate} bit/s fell below {floors[name]} dB")


if __name__ == "__main__":
    main()
