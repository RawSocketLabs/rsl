#!/usr/bin/env python3
"""Check with ffmpeg that WAV and FLAC files made by `rmedia convert` sound like their source.

convertcheck.py <folder> [FILE...]

Makes FLAC files in the folder with ffmpeg: 16, 24 and 32 bits, one to eight channels, and several rates. WAV files
too, of 8 bits as well, some of them as RF64, and some that came through a pipe and so don't say how long they are.
Each of them, and of any files of FLAC or PCM named after the folder, is converted whole and between two
times. ffmpeg has to decode the same samples of the new file as of that part of the source, and ffprobe has to say
the same of it as of a WAV file that ffmpeg makes. Which speakers one or two channels are for is left out of that: neither
program says it of every such file. Files that end before the first of the times are only converted whole.
All of that is done twice, for a new WAV file and for a new FLAC file. The latter also has to have the checksum
that ffmpeg puts into its own.

It also stores noise as FLAC and as PCM in MP4, QuickTime and Matroska files: alone, with pictures, starting later
than those, in fragments, and copied from the middle on. As every piece of noise is different, the samples of the
new file themselves say which of the source they are. They have to be all of those, in one piece, and at their time.
The clock of the pictures in MP4 and QuickTime files counts nothing but pictures here, so that it shows whether a part
starts and ends where `rmedia cut` would.

Opus loses a little, so there the samples only have to be next to those that libopus decodes, by way of ffmpeg, whose
own decoder of Opus is too far off for that. The files are Ogg, WebM, Matroska and MP4, also in fragments, alone and with
pictures that start before the sound. They have one to eight channels, packets of 2.5 to 120 ms, and settings for
speech and for music. A part from late in a file may be a little further off, as a decoder that starts in the middle
needs a while to get going.

A file that rmedia refuses, or converts and exits with 1, is listed with the reason. That is only a failure if
this script made the file.
"""

from array import array
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import random
import struct
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
RMEDIA = ROOT / "target/debug/rmedia"
FROM, TO = 0.31, 1.234

# How long the noise in tracks is, how much later than the pictures it starts, and where a copy of it begins.
LENGTH, LATE, MIDDLE = 4, 0.7331, 1.3337
PICTURES = 25

TO_KINDS = ("wav", "flac")

# Opus is always decoded at this rate. A part from after the first second is decoded from a second before it on.
OPUS_RATE = 48000
OPUS_PARTS = ((FROM, TO), (2.31, 3.4))

# The speakers that Opus has for each number of channels.
OPUS_SPEAKERS = ("mono", "stereo", "3.0", "quad", "5.0", "5.1", "6.1", "7.1")

# How far off its samples may be then.
FAR = 100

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


def make_wav(folder, bits, channels, rate, way):
    path = folder / f"{bits}-{channels}-{rate}-{way}.wav"
    tones = "|".join(f"0.5*sin({300 + 97 * channel}*t)" for channel in range(channels))
    sound = ["-f", "lavfi", "-i", f"aevalsrc={tones}:s={rate}:d=2", "-c:a", pcm(bits), "-f", "wav"]
    command = ["ffmpeg", "-v", "error", "-y", *sound, *(["-rf64", "always"] if way == "rf64" else [])]
    if way == "pipe":
        with path.open("wb") as file:
            made = subprocess.Popen([*command, "-"], stdout=subprocess.PIPE)
            file.write(made.communicate()[0])
    else:
        output(*command, path)
    return path


def pcm(bits):
    return f"pcm_s{(bits + 7) // 8 * 8}le" if bits > 8 else "pcm_u8"


def samples(path, *options):
    """The checksum of all samples, as ffmpeg decodes them."""
    command = ["-v", "error", "-i", path, "-map", "0:a", *options, "-c:a", "pcm_s32le", "-f", "md5", "-"]
    return output("ffmpeg", *command)


def probe(path, entries):
    show = ["-select_streams", "a", "-show_entries", f"stream={entries}", "-of", "csv=p=0"]
    return output("ffprobe", "-v", "error", *show, path)


def problems(path, folder, kind):
    """What is different, and what rmedia says if it isn't content with the source."""
    whole, part, theirs = (folder / f"{name}.{kind}" for name in ("whole", "part", "theirs"))
    done = subprocess.run([RMEDIA, "convert", path, whole], capture_output=True, text=True)
    said = done.stderr.strip().removeprefix("rmedia: ")
    if not whole.exists():
        return [], said
    different = []
    # The first is that of PCM as it is stored, and 0 for all else.
    bits = int(probe(path, "bits_per_sample")) or int(probe(path, "bits_per_raw_sample"))
    codec = ["-c:a", pcm(bits)] if kind == "wav" else [*SIZES[max(bits, 16)], "-strict", "-2"]
    output("ffmpeg", "-v", "error", "-i", path, "-map", "0:a", *codec, theirs)
    if samples(path) != samples(whole):
        different.append("the samples")
    about = "codec_name,sample_rate,channels,duration_ts"
    if int(probe(path, "channels")) > 2:
        about += ",channel_layout"
    if (ours := probe(whole, about)) != (other := probe(theirs, about)):
        different.append(f"{ours} is not {other}")
    # ffmpeg stores 8 bits as 16, so that its checksum is of other bytes.
    if kind == "flac" and bits > 8 and checksum(whole) != checksum(theirs):
        different.append("the checksum")
    if float(probe(whole, "duration")) <= FROM:
        return different, said
    subprocess.run([RMEDIA, "convert", path, part, "--from", str(FROM), "--to", str(TO)], capture_output=True)
    rate = int(probe(path, "sample_rate"))
    start, end = (int(time * rate + 0.5) for time in (FROM, TO))
    if not part.exists() or samples(path, "-af", f"atrim=start_sample={start}:end_sample={end}") != samples(part):
        different.append("the samples of a part")
    return different, said


def checksum(path):
    """What a FLAC file says of its samples."""
    return path.read_bytes()[26:42]


def noise(folder, bits, channels, rate):
    """The same samples in a file, and as they are."""
    path = folder / f"noise-{bits}-{channels}-{rate}.wav"
    samples = random.Random(1).randbytes(LENGTH * rate * channels * bits // 8)
    raw = ["-f", f"s{bits}le", "-ar", str(rate), "-ac", str(channels), "-i", "-"]
    command = ["ffmpeg", "-v", "error", "-y", *raw, "-c:a", f"pcm_s{bits}le", path]
    subprocess.run(command, input=samples, capture_output=True, check=True)
    return path, samples


def store(folder, pictures, sound, codec, kind):
    """The noise as a track of files of one kind, each with the time at which it starts, or None for a copy."""
    (path, _), bits = sound, int(sound[0].stem.split("-")[1])
    options = ["-c:v", "copy", "-c:a", codec, "-strict", "-2"]
    if codec == "flac":
        options += SIZES[bits]
    clock = [] if kind == "mkv" else ["-video_track_timescale", str(PICTURES)]
    both = ["-map", "0:v", "-map", "1:a", *options, *clock]
    ways = {
        "alone": (["-i", path, *options], 0),
        "both": (["-i", pictures, "-i", path, *both], 0),
        "late": (["-i", pictures, "-itsoffset", str(LATE), "-i", path, *both], LATE),
    }
    if kind != "mkv":
        in_fragments = ["-movflags", "frag_keyframe+empty_moov"]
        ways["fragments"] = (["-i", pictures, "-i", path, *both, *in_fragments], 0)
    files = []
    for way, (command, start) in ways.items():
        new = folder / f"{path.stem}-{codec}-{way}.{kind}"
        output("ffmpeg", "-v", "error", "-y", *command, new)
        files.append((new, start))
        if way == "both":
            copy = new.with_stem(f"{new.stem}-copy")
            output("ffmpeg", "-v", "error", "-y", "-ss", str(MIDDLE), "-i", new, "-t", "2", "-c", "copy", *clock, copy)
            files.append((copy, None))
    return files


def data(path, bits):
    """The samples in a new file."""
    if path.suffix == ".flac":
        raw = ["-c:a", f"pcm_s{bits}le", "-f", f"s{bits}le", "-"]
        return subprocess.run(["ffmpeg", "-v", "error", "-i", path, *raw], capture_output=True, check=True).stdout
    file, at = path.read_bytes(), 12
    while True:
        size = struct.unpack("<I", file[at + 4 : at + 8])[0]
        if file[at : at + 4] == b"data":
            return file[at + 8 : at + 8 + size]
        at += 8 + size


def placed(new, samples, frame):
    """How much silence there is, which sample is the first after it, and how many there are if all are right."""
    silence = next((at for at, byte in enumerate(new) if byte), len(new)) // frame
    heard = new[silence * frame :]
    first = samples.find(heard[:64])
    while first % frame and first > 0:
        first = samples.find(heard[:64], first + 1)
    is_right = first >= 0 and len(heard) >= 64 and samples[first : first + len(heard)] == heard
    return silence, first // frame, len(heard) // frame if is_right else 0


def check_track(path, start, samples, to):
    _, bits, channels, rate, _, way = path.stem.split("-")[:6]
    frame, rate = int(channels) * int(bits) // 8, int(rate)
    # A container may count in milliseconds.
    near = lambda samples, seconds: abs(samples - seconds * rate) <= rate / 1000 + 1
    different = []
    codec = f"pcm_s{bits}le" if to == "wav" else "flac"
    about = f"{codec},{rate},{channels}"
    with tempfile.TemporaryDirectory() as folder:
        whole, part = (Path(folder) / f"{name}.{to}" for name in ("whole", "part"))
        for new, options in ((whole, []), (part, ["--from", str(FROM), "--to", str(TO)])):
            done = subprocess.run([RMEDIA, "convert", path, new, *options], capture_output=True, text=True)
            if done.returncode:
                return [done.stderr.strip()]
            if (ours := probe(new, "codec_name,sample_rate,channels")) != about:
                different.append(f"{ours} is not {about}")
        silence, first, count = placed(data(whole, bits), samples, frame)
        if start is None:
            # A Matroska file can't hide what is before the middle, so its copy begins at the keyframe before that.
            # All copies end two seconds after the middle, but for a frame.
            begins = -0.001 <= MIDDLE - (first - silence) / rate < 0.4
            is_right = begins and abs((first + count) / rate - MIDDLE - 2) < 0.2
        else:
            is_right = near(silence, start) and first == 0 and count == LENGTH * rate
        if not is_right:
            different.append(f"the samples: {count} from {first} on after {silence} of silence")
        begin = first - silence
        silence, first, count = placed(data(part, bits), samples, frame)
        is_coarse = path.suffix != ".mkv" and way != "alone"
        begins, ends = (round(time * PICTURES) / PICTURES if is_coarse else time for time in (FROM, TO))
        moved = (first - silence - begin) / rate - begins
        longer = (silence + count) / rate - (ends - begins)
        if not count or max(abs(moved), abs(longer)) > 1.5 / rate:
            different.append(f"the samples of a part: {count} from {first} on after {silence} of silence")
    return different


def check_tracks(folder, pool):
    """Whether all are right, after saying what isn't."""
    pictures = folder / "pictures.mp4"
    moving = f"testsrc=r={PICTURES}:s=160x90:d={LENGTH}"
    output("ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", moving, "-c:v", "mpeg4", "-g", "25", pictures)
    sizes = [(16, 1, 11025), (16, 2, 44100), (24, 2, 48000), (24, 6, 96000), (16, 1, 22050)]
    sounds = list(pool.map(lambda size: noise(folder, *size), sizes))
    kinds = [("flac", "mp4"), ("flac", "mkv"), ("pcm", "mp4"), ("pcm", "mov"), ("pcm", "mkv")]
    kinds += [("pcm-be", "mov"), ("pcm-be", "mkv")]
    jobs = []
    for sound in sounds:
        bits = sound[0].stem.split("-")[1]
        codecs = {"flac": "flac", "pcm": f"pcm_s{bits}le", "pcm-be": f"pcm_s{bits}be"}
        jobs += [(sound, codecs[codec], kind) for codec, kind in kinds]
    stored = pool.map(lambda job: store(folder, pictures, *job), jobs)
    files = [(*file, job[0][1]) for job, some in zip(jobs, stored) for file in some]
    files = [(*file, to) for to in TO_KINDS for file in files]
    results = list(pool.map(lambda file: check_track(*file), files))
    for (path, *_, to), different in zip(files, results):
        for text in different:
            print(f"{path.name} to {to}: DIFFERENT {text}")
    right = results.count([])
    print(f"{right} of {len(files)} new files of a track have the same samples at the same time")
    return right == len(files)


def make_opus(folder, pictures, kind, channels, application, duration):
    """Files with the same sound, each with the time at which it starts."""
    tones = "|".join(f"0.3*sin({300 + 97 * channel}*t)+0.1*(random({channel})-0.5)" for channel in range(channels))
    sound = ["-f", "lavfi", "-i", f"aevalsrc={tones}:s={OPUS_RATE}:d={LENGTH}:c={OPUS_SPEAKERS[channels - 1]}"]
    options = ["-c:a", "libopus", "-application", application, "-frame_duration", duration]
    options += ["-b:a", f"{(20 if application == 'voip' else 64) * channels}k", "-c:v", "copy"]
    options += ["-mapping_family", "1"] if channels > 2 else []
    clock = ["-video_track_timescale", str(PICTURES)] if kind == "mp4" else []
    name = f"opus-{channels}-{application}-{duration}"
    alone, late = folder / f"{name}.{kind}", folder / f"{name}-late.{'mkv' if kind == 'webm' else kind}"
    if kind == "ogg":
        options += ["-c:v", "libtheora"]
    output("ffmpeg", "-v", "error", "-y", *sound, *options, alone)
    output("ffmpeg", "-v", "error", "-y", "-i", pictures, "-itsoffset", str(LATE), *sound, *options, *clock, late)
    files = [(alone, 0), (late, LATE)]
    if kind == "mp4":
        fragments = folder / f"{name}-fragments.mp4"
        in_fragments = ["-movflags", "frag_keyframe+empty_moov", "-frag_duration", "500000"]
        output("ffmpeg", "-v", "error", "-y", *sound, *options, *in_fragments, fragments)
        files.append((fragments, 0))
    return files


def check_opus(path, start, to):
    """What is different from what libopus decodes, if anything."""
    channels = int(path.stem.split("-")[1])
    # Whole numbers would be bent where they are loud, so these are not.
    command = ["ffmpeg", "-v", "error", "-c:a", "libopus", "-request_sample_fmt", "flt", "-i", path, "-map", "0:a"]
    decoded = subprocess.run([*command, "-c:a", "pcm_f32le", "-f", "f32le", "-"], capture_output=True, check=True)
    # ffmpeg does not leave out what an MP4 file says to at the end.
    theirs = array("f", decoded.stdout)[: LENGTH * OPUS_RATE * channels]
    if len(theirs) != LENGTH * OPUS_RATE * channels:
        return [f"ffmpeg finds {len(theirs) // channels} samples"]
    different = []
    with tempfile.TemporaryDirectory() as folder:
        whole = Path(folder) / f"whole.{to}"
        done = subprocess.run([RMEDIA, "convert", path, whole], capture_output=True, text=True)
        if done.returncode:
            return [done.stderr.strip()]
        about = f"{'flac' if to == 'flac' else 'pcm_s16le'},{OPUS_RATE},{channels}"
        if (ours := probe(whole, "codec_name,sample_rate,channels")) != about:
            different.append(f"{ours} is not {about}")
        new = array("h", data(whole, 16))
        silence = len(new) - len(theirs)
        # A container may count in milliseconds.
        if silence % channels or abs(silence / channels / OPUS_RATE - start) > 0.001:
            return [*different, f"{silence / channels} samples more"]
        if any(new[:silence]):
            different.append("there is sound before the start")
        furthest = max(map(distance, new[silence:], theirs))
        if furthest > 1:
            different.append(f"samples are off by {furthest}")
        for number, times in enumerate(OPUS_PARTS):
            part = Path(folder) / f"part-{number}.{to}"
            options = ["--from", str(times[0]), "--to", str(times[1])]
            subprocess.run([RMEDIA, "convert", path, part, *options], capture_output=True, check=True)
            # With pictures, a time is moved to the next start of one.
            times = [round(time * PICTURES) / PICTURES if start and path.suffix == ".mp4" else time for time in times]
            first, end = (int(time * OPUS_RATE + 0.5) * channels for time in times)
            wanted, some = new[first:end], array("h", data(part, 16))
            if len(some) != len(wanted):
                different.append(f"part {number} has {len(some) // channels} samples, not {len(wanted) // channels}")
            elif number == 0 and some != wanted:
                different.append("the samples of a part")
            elif (furthest := max(abs(one - other) for one, other in zip(some, wanted))) > FAR:
                different.append(f"samples of part {number} are off by {furthest}")
    return different


def distance(ours, theirs):
    return abs(ours - min(max(theirs * 32768, -32768), 32767))


def check_all_opus(folder, pictures, pool):
    """Whether all are right, after saying what isn't."""
    jobs = [("webm", channels, "audio", "20") for channels in range(1, 9)]
    jobs += [("mp4", channels, "audio", "20") for channels in (1, 2, 6)]
    durations = ("2.5", "5", "10", "20", "40", "60", "80", "120")
    jobs += [("mkv", 2, "audio", duration) for duration in durations]
    jobs += [(kind, 1, "voip", duration) for duration in ("20", "60") for kind in ("webm", "mp4")]
    jobs += [("webm", 2, "lowdelay", "10")]
    jobs += [("ogg", channels, "audio", "20") for channels in range(1, 9)]
    jobs += [("ogg", 2, "audio", duration) for duration in durations if duration != "20"]
    jobs += [("ogg", 1, "voip", duration) for duration in ("20", "60")]
    files = [file for some in pool.map(lambda job: make_opus(folder, pictures, *job), jobs) for file in some]
    files = [(*file, to) for file in files for to in TO_KINDS]
    results = list(pool.map(lambda file: check_opus(*file), files))
    for (path, _, to), different in zip(files, results):
        for text in different:
            print(f"{path.name} to {to}: DIFFERENT {text}")
    right = results.count([])
    print(f"{right} of {len(files)} new files of an Opus track have the samples that libopus decodes")
    return right == len(files)


def check(path, kind):
    with tempfile.TemporaryDirectory() as folder:
        try:
            return problems(path, Path(folder), kind)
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
        kinds = [(bits, channels, 48000, "file") for bits in (8, *SIZES) for channels in range(1, 9)]
        kinds += [(bits, 2, 44100, way) for bits in (8, *SIZES) for way in ("rf64", "pipe")]
        made += pool.map(lambda kind: make_wav(folder, *kind), kinds)
        files = [(path, to) for to in TO_KINDS for path in made + [Path(path) for path in sys.argv[2:]]]
        results = list(pool.map(lambda file: check(*file), files))
        is_fine = check_tracks(folder, pool)
        is_fine &= check_all_opus(folder, folder / "pictures.mp4", pool)
    right = 0
    for (path, to), (different, said) in zip(files, results):
        right += not different and not said
        is_fine &= not different and (not said or path not in made)
        for text in [*(f"DIFFERENT {text}" for text in different), *filter(None, [said])]:
            print(f"{path.name} to {to}: {text}")
    print(f"{right} of {len(files)} new files are the same and nothing is wrong with their source")
    sys.exit(not is_fine)


main()
