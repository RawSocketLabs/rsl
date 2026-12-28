#!/usr/bin/env python3
"""Check media-wav against ffmpeg.

wavcheck.py <folder>

Makes noise of one to eight channels and several sample sizes in the folder, and has the crate put it into WAV
files. ffprobe has to say of each what it is, and ffmpeg has to find the same samples in it. One file is over
4 GiB: for a few seconds the folder needs 5 GB, or 9 where files can not have holes.
"""

from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import hashlib
import json
import random
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
RATE = 48000

# What ffmpeg calls the speakers of this many channels, and their bits.
SPEAKERS = {
    1: ("mono", 0x4),
    2: ("stereo", 0x3),
    3: ("3.0", 0x7),
    4: ("quad", 0x33),
    5: ("5.0", 0x37),
    6: ("5.1", 0x3F),
    7: ("6.1", 0x70F),
    8: ("7.1", 0x63F),
}


def run(command, **options):
    return subprocess.run(command, check=True, capture_output=True, **options).stdout


def probe(path):
    entries = "stream=codec_name,sample_rate,channels,channel_layout,bits_per_sample,duration_ts"
    command = ["ffprobe", "-v", "error", "-show_entries", entries, "-of", "json", path]
    return json.loads(run(command))["streams"][0]


def samples(path):
    """The checksum of what ffmpeg reads from the file, each sample as 32 bits."""
    return run(["ffmpeg", "-v", "error", "-i", path, "-f", "md5", "-c:a", "pcm_s32le", "-"])


def check(folder, encoder, channels, bits, count):
    """What is wrong with the file that the crate makes, if anything."""
    size = (bits + 7) // 8
    unused = size * 8 - bits
    name = f"{channels}-{bits}-{count}"
    noise = random.Random(name)
    limit = 1 << (bits - 1)
    values = [noise.randrange(-limit, limit) for _ in range(channels * count)]
    values[:2] = [-limit, limit - 1][: len(values)]
    pcm, wav = folder / f"{name}.pcm", folder / f"{name}.wav"
    pcm.write_bytes(b"".join(value.to_bytes(size, "little", signed=True) for value in values))
    layout, speakers = SPEAKERS[channels]
    with wav.open("wb") as output:
        command = [encoder, pcm, str(RATE), str(channels), str(bits), str(speakers)]
        subprocess.run(command, check=True, stdout=output)

    found = probe(wav)
    codec = "pcm_u8" if size == 1 else f"pcm_s{size * 8}le"
    expected = (codec, str(RATE), channels, count)
    said = (found["codec_name"], found["sample_rate"], found["channels"], found["duration_ts"])
    if said != expected:
        return f"{name}: ffprobe says {said}"
    # The short header does not name the speakers, and ffprobe then says nothing of them.
    is_plain = channels <= 2 and bits in (8, 16)
    if found.get("channel_layout", layout if is_plain else None) != layout:
        return f"{name}: ffprobe says {found.get('channel_layout')}, not {layout}"
    scale = 1 << (32 - size * 8 + unused)
    full = b"".join((value * scale).to_bytes(4, "little", signed=True) for value in values)
    if samples(wav).split(b"=")[1].strip().decode() != hashlib.md5(full).hexdigest():
        return f"{name}: ffmpeg reads other samples"
    return None


def check_long(folder, encoder):
    """The same for a file of more than 4 GiB of silence, with a sound at its very end."""
    count = (1 << 30) + 5
    pcm, wav = folder / "long.pcm", folder / "long.wav"
    with pcm.open("wb") as file:
        file.truncate(count * 4 - 4)
        file.seek(0, 2)
        file.write(b"\x01\x02\x03\x04")
    try:
        with wav.open("wb") as output:
            subprocess.run([encoder, pcm, str(RATE), "2", "16"], check=True, stdout=output)
        found = probe(wav)["duration_ts"]
        if found != count:
            return f"long: ffprobe says {found} samples, not {count}"
        seek = ["-ss", str(count // RATE - 1)]
        end = run(["ffmpeg", "-v", "error", *seek, "-i", wav, "-f", "s16le", "-"])
        if end[-8:] != b"\0\0\0\0\x01\x02\x03\x04" or len(end) > 2 * RATE * 4:
            return f"long: ends in {end[-8:].hex(' ')}, {len(end)} bytes"
        return None
    finally:
        pcm.unlink()
        wav.unlink(missing_ok=True)


def main():
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    build = ["cargo", "build", "--quiet", "--release", "--manifest-path", ROOT / "Cargo.toml"]
    build += ["--target-dir", ROOT / "target", "-p", "media-wav", "--example", "pcm_to_wav"]
    subprocess.run(build, check=True)
    encoder = ROOT / "target/release/examples/pcm_to_wav"
    kinds = [
        (channels, bits, count)
        for channels in SPEAKERS
        for bits in (4, 8, 12, 16, 20, 24, 32)
        for count in (1, 4096, 10001)
    ]
    with ThreadPoolExecutor(16) as pool:
        long = pool.submit(check_long, folder, encoder)
        results = list(pool.map(lambda kind: check(folder, encoder, *kind), kinds))
        results.append(long.result())
    problems = [problem for problem in results if problem]
    print("\n".join(problems + [f"{len(results) - len(problems)} of {len(results)} files are right"]))
    sys.exit(bool(problems))


main()
