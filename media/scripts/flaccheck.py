#!/usr/bin/env python3
"""Check media-flac against ffmpeg on FLAC files of many kinds.

flaccheck.py <folder> [FILE...]

Makes the files in the folder with ffmpeg: every compression level, sample size, kind of stereo and
order of the predictor, many rates and block sizes, and one to eight channels. What the crate decodes of
each, and of any files named after the folder, has to be what ffmpeg does, and has to fit the file's own
checksum. ffmpeg shifts samples that do not fill whole bytes, so for those only the checksum counts.
"""

from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
FFMPEG = ["ffmpeg", "-v", "error", "-y"]

# Noise and a tone. In `APART`, left and right are nearly opposite, so that 32 bits do not hold their
# difference.
NOISE = "anoisesrc=r=48000:d=2:a=0.5:c=pink:seed=1"
ALIKE = f"{NOISE},aeval=val(0)+0.4*sin(2*PI*440*t)|val(0)*0.9+0.4*sin(2*PI*440*t)"
APART = f"{NOISE},aeval=val(0)+0.3*sin(2*PI*440*t)|val(0)*-0.9+0.4*sin(2*PI*440*t)"

# How to ask for each sample size.
SIZES = {
    16: ["-sample_fmt", "s16"],
    24: ["-sample_fmt", "s32", "-bits_per_raw_sample", "24"],
    32: ["-sample_fmt", "s32", "-bits_per_raw_sample", "32"],
}


def kinds():
    """The name of each file, its sound and how to encode it."""
    for size, bits in SIZES.items():
        for level in range(13):
            yield f"level{level}-{size}", ALIKE, [*bits, "-compression_level", str(level)]
        for channels in (1, 3, 4, 5, 6, 7, 8):
            yield f"channels{channels}-{size}", ALIKE, [*bits, "-ac", str(channels)]
        for mode in ("indep", "left_side", "right_side", "mid_side"):
            yield f"{mode}-{size}", APART, [*bits, "-ch_mode", mode]
        for order in (*range(1, 13), 16, 31, 32):
            orders = ["-min_prediction_order", str(order), "-max_prediction_order", str(order)]
            yield f"order{order}-{size}", ALIKE, [*bits, "-lpc_type", "cholesky", *orders]
        for order in range(5):
            orders = ["-min_prediction_order", str(order), "-max_prediction_order", str(order)]
            yield f"fixed{order}-{size}", ALIKE, [*bits, "-lpc_type", "fixed", *orders]
    for block in (16, 17, 192, 576, 1000, 4608, 32768, 65535):
        yield f"block{block}", ALIKE, [*SIZES[16], "-frame_size", str(block)]
    for rate in (8000, 11025, 12340, 22050, 44100, 88200, 96000, 192000, 352800):
        yield f"rate{rate}", ALIKE, [*SIZES[16], "-ar", str(rate)]


def make(folder, kind):
    name, sound, options = kind
    path = folder / f"{name}.flac"
    command = ["-f", "lavfi", "-i", sound, "-c:a", "flac", *options, "-strict", "-2", path]
    subprocess.run([*FFMPEG, *command], check=True)
    return path


def compare(decoder, path):
    """What is wrong with how the crate decodes this file, if anything."""
    probe = ["ffprobe", "-v", "error", "-show_entries", "stream=bits_per_raw_sample", "-of", "csv=p=0", path]
    bits = int(subprocess.run(probe, check=True, capture_output=True, text=True).stdout.split()[0])
    ours = subprocess.run([decoder, path], capture_output=True)
    if ours.returncode:
        return ours.stderr.decode().strip()
    if bits % 8 == 0 and (problem := differs(ours.stdout, path, bits)):
        return problem
    return None if b"is right" in ours.stderr else ours.stderr.decode().strip()


def differs(ours, path, bits):
    """How the samples of ffmpeg are not these, if they are not."""
    raw = [*FFMPEG, "-i", path, "-f", "s8" if bits == 8 else f"s{bits}le", "-"]
    theirs = subprocess.run(raw, capture_output=True)
    if theirs.returncode:
        return "ffmpeg can not decode it"
    if theirs.stdout and ours == theirs.stdout:
        return None
    return f"{len(ours)} bytes of samples are not the {len(theirs.stdout)} of ffmpeg"


def main():
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    build = ["cargo", "build", "--quiet", "--release", "--manifest-path", ROOT / "Cargo.toml"]
    build += ["--target-dir", ROOT / "target", "-p", "media-flac", "--example", "flac_to_pcm"]
    subprocess.run(build, check=True)
    decoder = ROOT / "target/release/examples/flac_to_pcm"
    with ThreadPoolExecutor(16) as pool:
        files = list(pool.map(lambda kind: make(folder, kind), kinds()))
        files += map(Path, sys.argv[2:])
        results = list(pool.map(lambda path: compare(decoder, path), files))
    problems = [(path, problem) for path, problem in zip(files, results) if problem]
    for path, problem in problems:
        print(f"{path.name}: {problem}")
    print(f"{len(files) - len(problems)} of {len(files)} files are right")
    sys.exit(bool(problems))


main()
