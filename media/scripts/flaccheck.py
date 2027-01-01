#!/usr/bin/env python3
"""Check media-flac against ffmpeg on FLAC files of many kinds.

flaccheck.py <folder> [FILE...]

Makes the files in the folder with ffmpeg: every compression level, sample size, kind of stereo and
order of the predictor, many rates and block sizes, and one to eight channels. What the crate decodes of
each, and of any files named after the folder, has to be what ffmpeg does, and has to fit the file's own
checksum. ffmpeg shifts samples that do not fill whole bytes, so for those only the checksum counts.

Then the crate encodes those samples again, and ffmpeg has to decode the very same ones from that. The last line
says how large these files are, all together, next to those that ffmpeg made at its default level.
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


def compare(programs, path, again):
    """What is wrong with how the crate decodes this file and encodes it again as another, if anything, and the sizes
    of both."""
    decoder, encoder = programs
    entries = "stream=bits_per_raw_sample,sample_rate,channels"
    probe = ["ffprobe", "-v", "error", "-show_entries", entries, "-of", "default=nk=1:nw=1", path]
    lines = subprocess.run(probe, check=True, capture_output=True, text=True).stdout.split()
    rate, channels, bits = map(int, lines[:3])
    ours = subprocess.run([decoder, path], capture_output=True)
    if ours.returncode:
        return ours.stderr.decode().strip(), None
    if bits % 8 == 0 and (problem := differs(ours.stdout, path, bits)[0]):
        return problem, None
    if b"is right" not in ours.stderr:
        return ours.stderr.decode().strip(), None

    command = [encoder, str(rate), str(channels), str(bits), again]
    made = subprocess.run(command, input=ours.stdout, capture_output=True)
    if made.returncode:
        return made.stderr.decode().strip(), None
    problem, complaint = differs(ours.stdout, again, bits) if bits % 8 == 0 else (None, None)
    if problem or complaint:
        return f"encoded again: {problem or complaint}", None
    return None, (again.stat().st_size, path.stat().st_size)


def differs(ours, path, bits):
    """How the samples of ffmpeg are not these, if they are not, and what it complains of, if anything."""
    raw = ["ffmpeg", "-v", "warning", "-i", path, "-f", "s8" if bits == 8 else f"s{bits}le", "-"]
    theirs = subprocess.run(raw, capture_output=True)
    if theirs.returncode:
        return "ffmpeg can not decode it", None
    if not theirs.stdout or ours != theirs.stdout:
        return f"{len(ours)} bytes of samples are not the {len(theirs.stdout)} of ffmpeg", None
    return None, theirs.stderr.decode().strip()


def build():
    """The programs that decode and encode with the crate."""
    names = ["flac_to_pcm", "pcm_to_flac"]
    command = ["cargo", "build", "--quiet", "--release", "--manifest-path", ROOT / "Cargo.toml"]
    command += ["--target-dir", ROOT / "target", "-p", "media-flac"]
    for name in names:
        command += ["--example", name]
    subprocess.run(command, check=True)
    return [ROOT / "target/release/examples" / name for name in names]


def main():
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    programs = build()
    with ThreadPoolExecutor(16) as pool:
        files = list(pool.map(lambda kind: make(folder, kind), kinds()))
        files += map(Path, sys.argv[2:])
        again = [folder / f"again{number}.flac" for number in range(len(files))]
        results = list(pool.map(lambda pair: compare(programs, *pair), zip(files, again)))
    problems = [(path, problem) for path, (problem, _) in zip(files, results) if problem]
    for path, problem in problems:
        print(f"{path.name}: {problem}")
    print(f"{len(files) - len(problems)} of {len(files)} files are right")

    # The files that ffmpeg made with its usual settings but for the sample size.
    usual = [sizes for path, (_, sizes) in zip(files, results) if sizes and path.stem.startswith("level5-")]
    if usual:
        ours, theirs = map(sum, zip(*usual))
        print(f"encoded again, those of level 5 take {ours / theirs:.1%} of the bytes")
    sys.exit(bool(problems))


main()
