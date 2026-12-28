#!/usr/bin/env python3
"""Check media-opus against libopus, which has to be installed.

opuscheck.py <folder> [FILE.bit...]

Encodes noise, tones and clicks with libopus, with every frame length and bandwidth and many bit rates, and makes
packets that are random or damaged. What the crate decodes of them has to be what libopus does, to a stereo and a
mono output: the same final range after every packet, and samples that differ by less than a 20,000th of the
loudest. So it has to be for any files named after the folder, such as the test vectors of RFC 8251. The crate only
decodes CELT yet, which are vectors 01, 07 and 11.

The files `mixed` and `random` are the clips of the crate's own tests. It makes the packets of `many` itself.
"""

from array import array
from concurrent.futures import ProcessPoolExecutor
from ctypes import CDLL, byref, c_char_p, c_float, c_int, c_uint32, c_void_p, create_string_buffer, memmove
from ctypes.util import find_library
from pathlib import Path
import math
import random
import struct
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
RATE = 48000
MOST_SAMPLES = 5760

# From opus_defines.h.
LOW_DELAY = 2051
SET_BITRATE, SET_BANDWIDTH, SET_FORCE_CHANNELS = 4002, 4008, 4022
SET_NO_INVERSION, FINAL_RANGE = 4046, 4031
BANDWIDTHS = (1101, 1103, 1104, 1105)

opus = CDLL(find_library("opus") or "libopus.so.0")
opus.opus_encoder_create.restype = opus.opus_decoder_create.restype = c_void_p
opus.opus_encoder_ctl.argtypes = opus.opus_decoder_ctl.argtypes = [c_void_p, c_int]
opus.opus_encoder_destroy.argtypes = opus.opus_decoder_destroy.argtypes = [c_void_p]
opus.opus_encode_float.argtypes = [c_void_p, c_void_p, c_int, c_char_p, c_int]
opus.opus_decode_float.argtypes = [c_void_p, c_char_p, c_int, c_void_p, c_int, c_int]


class Encoder:
    """Encodes stereo with CELT, one frame at a time."""

    def __init__(self):
        self.state = opus.opus_encoder_create(RATE, 2, LOW_DELAY, byref(c_int()))

    def __del__(self):
        opus.opus_encoder_destroy(self.state)

    def set(self, setting, value):
        if opus.opus_encoder_ctl(self.state, setting, c_int(value)) != 0:
            raise ValueError(f"setting {setting} can't be {value}")

    def encode(self, sound):
        out = create_string_buffer(1276)
        size = opus.opus_encode_float(self.state, sound.buffer_info()[0], len(sound) // 2, out, len(out))
        if size < 0:
            raise ValueError(f"libopus can't encode: {size}")
        return out.raw[:size]


class Decoder:
    """Decodes to this many channels, just as RFC 6716 says."""

    def __init__(self, channels):
        self.channels = channels
        self.state = opus.opus_decoder_create(RATE, channels, byref(c_int()))
        # By default, sound that is opposite in both channels is changed for a mono output.
        opus.opus_decoder_ctl(self.state, SET_NO_INVERSION, c_int(0))

    def __del__(self):
        opus.opus_decoder_destroy(self.state)

    def decode(self, packet):
        """The samples, and the final range."""
        sound = (c_float * (MOST_SAMPLES * self.channels))()
        count = opus.opus_decode_float(self.state, packet, len(packet), sound, MOST_SAMPLES, 0)
        if count < 0:
            raise ValueError(f"libopus can't decode: {count}")
        final = c_uint32()
        opus.opus_decoder_ctl(self.state, FINAL_RANGE, byref(final))
        return array("f", sound[: count * self.channels]), final.value

    def saved(self):
        size = opus.opus_decoder_get_size(self.channels)
        copy = create_string_buffer(size)
        memmove(copy, self.state, size)
        return copy

    def restore(self, copy):
        memmove(self.state, copy, len(copy))


def sound(start, count, seed):
    """Stereo noise that comes and goes, a tone that slides, and a click now and then."""
    noise = random.Random(f"{seed}-{start}")
    samples = array("f")
    for at in range(start, start + count):
        time = at / RATE
        tone = 0.3 * math.sin(2 * math.pi * (220 + 400 * time) * time)
        hiss = 0.1 * (1 + math.sin(40 * time)) * noise.uniform(-1, 1)
        click = 0.5 if at % 1777 < 8 else 0.0
        samples.extend((tone + hiss + click, 0.7 * tone - 0.8 * hiss + click))
    return samples


def encoded(length, bandwidth, channels, bitrate, seconds):
    """Packets that all have the same settings."""
    encoder = Encoder()
    for setting, value in zip((SET_BANDWIDTH, SET_FORCE_CHANNELS, SET_BITRATE), (bandwidth, channels, bitrate)):
        encoder.set(setting, value)
    return [encoder.encode(sound(at, length, bitrate)) for at in range(0, int(seconds * RATE), length)]


def mixed():
    """A few packets, with other settings for every second one."""
    encoder = Encoder()
    packets, at = [], 0
    for step in range(16):
        encoder.set(SET_BANDWIDTH, BANDWIDTHS[-1 - step // 4 % 4])
        encoder.set(SET_FORCE_CHANNELS, 1 if step % 5 == 3 else 2)
        encoder.set(SET_BITRATE, (32000, 64000, 128000, 256000)[step * 3 % 4])
        for _ in range(2):
            length = 120 << step % 4
            packets.append(encoder.encode(sound(at, length, "mixed")))
            at += length
    return packets


def random_packets(count, seed, loudest=math.inf):
    """Random bytes that are packets of CELT, except for those that would be louder."""
    noise = random.Random(seed)
    decoder = Decoder(2)
    packets = []
    while len(packets) < count:
        size = noise.choice((noise.randrange(2, 20), noise.randrange(2, 100), noise.randrange(2, 1275)))
        if loudest < math.inf:
            size = min(size, 200)
        kind = 0x80 | noise.randrange(32) << 2
        if loudest == math.inf and size % 2 == 0 and size >= 4:
            # Two frames of the same size.
            kind |= noise.randrange(2)
        packet = bytes([kind]) + noise.randbytes(size)
        before = decoder.saved()
        samples, _ = decoder.decode(packet)
        if max(map(abs, samples)) <= loudest:
            packets.append(packet)
        else:
            decoder.restore(before)
    return packets


def many():
    """The random packets of the crate's own tests."""
    state = 1

    def below(end):
        nonlocal state
        state = (state * 1664525 + 1013904223) % 2**32
        return (state >> 16) % end

    packets = []
    for _ in range(3000):
        first = 0x80 + 4 * below(32) + below(2)
        size = 4 + 2 * below((9, 50, 636)[below(3)])
        packets.append(bytes([first, *(below(256) for _ in range(size))]))
    return packets


def damaged(packets, seed):
    """The same packets, of which some have wrong bits or are cut short."""
    noise = random.Random(seed)
    result = []
    for packet in packets:
        packet = bytearray(packet)
        for _ in range(noise.randrange(3) if len(packet) > 3 else 0):
            packet[noise.randrange(1, len(packet))] ^= 1 << noise.randrange(8)
        if noise.randrange(4) == 0 and len(packet) > 3:
            del packet[noise.randrange(3, len(packet)) :]
        result.append(bytes(packet))
    return result


def kinds():
    """The name of each file, and how to make its packets."""
    yield "mixed", mixed, ()
    yield "random", random_packets, (24, "clip", 1.0)
    yield "many", many, ()
    for number in range(16):
        yield f"random{number}", random_packets, (1500, number)
    for length in (120, 240, 480, 960):
        for bandwidth in BANDWIDTHS:
            for channels in (1, 2):
                for bitrate in (16000, 48000, 96000, 256000, 510000):
                    settings = (length, bandwidth, channels, bitrate, 1)
                    yield "-".join(map(str, settings)), encoded, settings


def make(folder, name, kind, settings):
    """Writes the packets to files, and once more with damage."""
    packets = kind(*settings)
    paths = []
    versions = {name: packets}
    if kind is encoded:
        versions[f"{name}-damaged"] = damaged(packets, name)
    for name, packets in versions.items():
        path = folder / f"{name}.bit"
        decoder = Decoder(2)
        with path.open("wb") as file:
            for packet in packets:
                _, final = decoder.decode(packet)
                file.write(struct.pack(">II", len(packet), final) + packet)
        paths.append(path)
    return paths


def packets_of(path):
    data = path.read_bytes()
    at = 0
    while at < len(data):
        (size,) = struct.unpack_from(">I", data, at)
        yield data[at + 8 : at + 8 + size]
        at += 8 + size


def compare(program, path, channels):
    """What is wrong with how the crate decodes this file, if anything."""
    ours = subprocess.run([program, path, "mono" if channels == 1 else "stereo"], capture_output=True)
    if ours.returncode:
        return ours.stderr.decode().strip()
    decoder = Decoder(channels)
    theirs = [decoder.decode(packet)[0] for packet in packets_of(path)]
    samples = array("f", ours.stdout)
    if len(samples) != sum(map(len, theirs)):
        return f"{len(samples)} samples are not the {sum(map(len, theirs))} of libopus"
    at, loudest = 0, 1e-3
    for number, packet in enumerate(theirs):
        # Random packets can be a million times louder than any sound, and are heard for a while.
        loudest = max(loudest * 0.9, max(map(abs, packet)))
        distances = [abs(one - other) for one, other in zip(packet, samples[at : at + len(packet)])]
        # What is no number is not close to any.
        if not all(distance <= loudest / 20_000 for distance in distances):
            return f"packet {number} is off by {max(distances):.2g}, where the loudest is {loudest:.2g}"
        at += len(packet)
    return None


def build():
    """The program that decodes with the crate."""
    command = ["cargo", "build", "--quiet", "--release", "--manifest-path", ROOT / "Cargo.toml"]
    command += ["--target-dir", ROOT / "target", "-p", "media-opus", "--example", "opus_to_pcm"]
    subprocess.run(command, check=True)
    return ROOT / "target/release/examples/opus_to_pcm"


def check(job):
    program, path, channels = job
    return path, channels, compare(program, path, channels)


def main():
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    program = build()
    with ProcessPoolExecutor(16) as pool:
        made = [pool.submit(make, folder, *kind) for kind in kinds()]
        files = [path for paths in made for path in paths.result()]
        files += map(Path, sys.argv[2:])
        jobs = [(program, path, channels) for path in files for channels in (1, 2)]
        results = list(pool.map(check, jobs))
    problems = [result for result in results if result[2]]
    for path, channels, problem in problems:
        print(f"{path.name} to {'mono' if channels == 1 else 'stereo'}: {problem}")
    print(f"{len(results) - len(problems)} of {len(results)} are right")

    # What the clips decode to, for the crate's tests.
    for name in ("mixed", "random"):
        decoder = Decoder(2)
        with (folder / f"{name}.pcm").open("wb") as file:
            for packet in packets_of(folder / f"{name}.bit"):
                samples, _ = decoder.decode(packet)
                limited = (max(-32768, min(32767, round(sample * 32768))) for sample in samples)
                file.write(struct.pack(f"<{len(samples)}h", *limited))
    sys.exit(bool(problems))


if __name__ == "__main__":
    main()
