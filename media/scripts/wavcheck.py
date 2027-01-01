#!/usr/bin/env python3
"""Check media-wav against ffmpeg.

wavcheck.py <folder> [WAV file...]

Makes noise of one to eight channels and several sample sizes in the folder, and has the crate put it into WAV
files. ffprobe has to say of each what it is, and ffmpeg has to find the same samples in it. One file is over
4 GiB: for a few seconds the folder needs 5 GB, or 9 where files can not have holes.

Then ffmpeg makes WAV files, and the crate has to find the samples of each where ffprobe does, and those of any
other files given.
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


def make(folder, codec, channels, rf64, is_piped):
    """A file that ffmpeg makes of a tone, by itself or through a pipe."""
    wav = folder / f"{codec}-{channels}-{rf64}{'-pipe' if is_piped else ''}.wav"
    tone = f"sine=r=44100:d=0.31,aformat=channel_layouts={SPEAKERS[channels][0]}"
    command = ["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", tone, "-c:a", codec]
    command += ["-metadata", "title=odd", "-rf64", rf64, "-f", "wav"]
    if is_piped:
        wav.write_bytes(run([*command, "-"]))
    else:
        run([*command, wav])
    return wav


def check_read(wav, reader):
    """What the crate finds in a file and ffprobe does not, if anything."""
    command = ["ffprobe", "-v", "error", "-select_streams", "a:0", "-of", "json", "-show_entries"]
    entries = "stream=codec_tag,sample_rate,channels,bits_per_sample:packet=pos,size"
    found = json.loads(run([*command, entries, wav]))
    stream, packets = found["streams"][0], found["packets"]
    lines = run([reader, wav]).decode().splitlines()
    said = next(line for line in lines if line.startswith("fmt "))
    place = next(line for line in lines if line.startswith("data ")).split()[1].strip(",")
    start, end = map(int, place.split(".."))
    codec = int(stream["codec_tag"], 16)
    expected = f"fmt codec {codec}, {stream['channels']} channels, {stream['sample_rate']} Hz"
    if not said.startswith(expected):
        return f"{wav.name}: {said}, not {expected}"
    if not packets:
        return f"{wav.name}: ffprobe finds no samples" if start != end else None
    if start != int(packets[0]["pos"]):
        return f"{wav.name}: the samples start at {start}, not {packets[0]['pos']}"
    # ffmpeg leaves out what is not a whole packet at the end.
    last = packets[-1]
    left = end - int(last["pos"]) - int(last["size"])
    if left == -1 and end % 2 == 1 and "-always" in wav.name:
        # It takes the byte that makes the size even for a sample, as ffmpeg counts it when it writes such a file.
        left = 0
    if not 0 <= left < max(int(packet["size"]) for packet in packets):
        return f"{wav.name}: {left} bytes are left over"
    align = stream["channels"] * stream["bits_per_sample"] // 8
    if codec in (1, 3, 6, 7) and left >= align:
        return f"{wav.name}: {left} bytes are left over"
    return None


def main():
    folder = Path(sys.argv[1])
    others = [Path(path) for path in sys.argv[2:]]
    folder.mkdir(parents=True, exist_ok=True)
    build = ["cargo", "build", "--quiet", "--release", "--manifest-path", ROOT / "Cargo.toml"]
    build += ["--target-dir", ROOT / "target", "-p", "media-wav", "--examples"]
    subprocess.run(build, check=True)
    encoder = ROOT / "target/release/examples/pcm_to_wav"
    reader = ROOT / "target/release/examples/list_wav"
    codecs = "pcm_u8 pcm_s16le pcm_s24le pcm_s32le pcm_f32le pcm_f64le pcm_alaw pcm_mulaw adpcm_ms adpcm_ima_wav"
    made = [
        (codec, channels, rf64, is_piped)
        for codec in codecs.split()
        for channels in (1, 2, 6)
        if channels < 6 or codec.startswith("pcm")
        for rf64 in ("never", "always")
        for is_piped in (False, True)
        # ffmpeg itself finds no samples in an RF64 file that it wrote into a pipe.
        if not (is_piped and rf64 == "always")
    ]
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
        wavs = [*pool.map(lambda kind: make(folder, *kind), made), *others]
        results += pool.map(lambda wav: check_read(wav, reader), wavs)
    problems = [problem for problem in results if problem]
    print("\n".join(problems + [f"{len(results) - len(problems)} of {len(results)} files are right"]))
    sys.exit(bool(problems))


main()
