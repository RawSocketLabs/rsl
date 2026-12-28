#!/usr/bin/env python3
"""Check with ffmpeg that WAV files made by `rmedia convert` sound like their FLAC source.

convertcheck.py <folder> [FILE...]

Makes FLAC files in the folder with ffmpeg: 16, 24 and 32 bits, one to eight channels, and several rates.
Each of them, and of any files named after the folder, is converted whole and between two times. ffmpeg has to
decode the same samples of the new file as of that part of the source, and ffprobe has to say the same of it
as of a WAV file that ffmpeg makes. Which speakers one or two channels are for is left out of that: neither
program says it of every such file.

A file that rmedia refuses, or converts and exits with 1, is listed with the reason. That is only a failure if
this script made the file.
"""

from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
RMEDIA = ROOT / "target/debug/rmedia"
FROM, TO = 0.3, 1.234

SIZES = {
    16: ["-sample_fmt", "s16"],
    24: ["-sample_fmt", "s32", "-bits_per_raw_sample", "24"],
    32: ["-sample_fmt", "s32", "-bits_per_raw_sample", "32"],
}


def output(*command):
    return subprocess.run(command, capture_output=True, check=True, text=True).stdout.strip()


def make(folder, bits, channels, rate):
    path = folder / f"{bits}-{channels}-{rate}.flac"
    # Each channel is another tone, so that none can be taken for another.
    tones = "|".join(f"0.5*sin({300 + 97 * channel}*t)" for channel in range(channels))
    sound = f"aevalsrc={tones}:s={rate}:d=2"
    options = [*SIZES[bits], "-strict", "-2"]
    output("ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", sound, *options, path)
    return path


def samples(path, *options):
    """The checksum of all samples, as ffmpeg decodes them."""
    command = ["-v", "error", "-i", path, "-map", "0:a", *options, "-c:a", "pcm_s32le", "-f", "md5", "-"]
    return output("ffmpeg", *command)


def probe(path, entries):
    show = ["-select_streams", "a", "-show_entries", f"stream={entries}", "-of", "csv=p=0"]
    return output("ffprobe", "-v", "error", *show, path)


def problems(path, folder):
    """What is different, and what rmedia says if it isn't content with the source."""
    whole, part, theirs = (folder / f"{name}.wav" for name in ("whole", "part", "theirs"))
    done = subprocess.run([RMEDIA, "convert", path, whole], capture_output=True, text=True)
    said = done.stderr.strip().removeprefix("rmedia: ")
    if not whole.exists():
        return [], said
    different = []
    bits = int(probe(path, "bits_per_raw_sample"))
    codec = f"pcm_s{(bits + 7) // 8 * 8}le" if bits > 8 else "pcm_u8"
    output("ffmpeg", "-v", "error", "-i", path, "-map", "0:a", "-c:a", codec, theirs)
    if samples(path) != samples(whole):
        different.append("the samples")
    about = "codec_name,sample_rate,channels,duration_ts"
    if int(probe(path, "channels")) > 2:
        about += ",channel_layout"
    if (ours := probe(whole, about)) != (other := probe(theirs, about)):
        different.append(f"{ours} is not {other}")
    subprocess.run([RMEDIA, "convert", path, part, "--from", str(FROM), "--to", str(TO)], capture_output=True)
    rate = int(probe(path, "sample_rate"))
    start, end = (int(time * rate + 0.5) for time in (FROM, TO))
    if not part.exists() or samples(path, "-af", f"atrim=start_sample={start}:end_sample={end}") != samples(part):
        different.append("the samples of a part")
    return different, said


def check(path):
    with tempfile.TemporaryDirectory() as folder:
        try:
            return problems(path, Path(folder))
        except subprocess.CalledProcessError as error:
            return [f"ffmpeg fails: {error.stderr.splitlines()[0]}"], ""


def main():
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    output("cargo", "build", "--quiet", "--manifest-path", ROOT / "Cargo.toml", "-p", "media-cli")
    kinds = [(bits, channels, 48000) for bits in SIZES for channels in range(1, 9)]
    kinds += [(16, 2, rate) for rate in (8000, 11025, 12340, 44100, 96000, 192000)]
    with ThreadPoolExecutor(16) as pool:
        made = list(pool.map(lambda kind: make(folder, *kind), kinds))
        files = made + [Path(path) for path in sys.argv[2:]]
        results = list(pool.map(check, files))
    right = 0
    is_fine = True
    for path, (different, said) in zip(files, results):
        right += not different and not said
        is_fine &= not different and (not said or path not in made)
        for text in [*(f"DIFFERENT {text}" for text in different), *filter(None, [said])]:
            print(f"{path.name}: {text}")
    print(f"{right} of {len(files)} files are the same and nothing is wrong with them")
    sys.exit(not is_fine)


main()
