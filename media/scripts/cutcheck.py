#!/usr/bin/env python3
"""Check with ffmpeg that what `rmedia cut` and `rmedia remux` make plays like the source.

cutcheck.py <folder with MP4 and MOV clips>

Each clip is remuxed, and cut between several times. ffmpeg decodes the source and the new file, and:
- all pictures that are on at some time in the cut must be there, each the same to the bit and at the same
  time. A picture that is already on when the cut starts has to start there;
- sound must be the same as the source's at the same time, to 1 part in 200 of full scale. Most is the same
  to 1 in 50,000, but IMA ADPCM packets start with a rounded value, and Opus may be 1 part in 100 off.
  Times may differ by two samples, because they are rounded to the clock of the file;
- there must be sound from the start to the end, if the source has it, and none before or after.

When pictures of the source are shown is worked out here from what raw_dump.py finds, because ffmpeg drops
a picture that an edit goes through and shows the next one too early. Of the new file, ffmpeg must say the
same as this script does.

rmedia moves a cut to the start of a picture that is at most 0.5 ms before or less than 1 ms after it. This
script works out for itself which that is.

A clip that rmedia says it can't copy yet is listed as refused, which is not a failure.
"""

from array import array
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
RMEDIA = HERE / "../../target/debug/rmedia"
# What it says of old QuickTime sound, such as IMA ADPCM.
REFUSED = "sound in groups of samples can't be copied"
BEFORE, AFTER = 0.0005, 0.001
# Parts of the length to cut between.
CUTS = [(0.0, 0.5), (0.3, 0.7), (0.47, 1.0), (0.81, 0.86)]


def output(*command):
    return subprocess.run(command, capture_output=True, check=True).stdout


def probe(clip, *options):
    return json.loads(output("ffprobe", "-v", "error", "-of", "json", *options, clip))


def dump(clip):
    """The clock, edits and samples of each track, found without rmedia or ffmpeg."""
    tracks = {}
    for line in output(sys.executable, HERE / "raw_dump.py", clip).decode().splitlines():
        kind, n, *rest = line.split(" ")
        if kind == "track":
            tracks[int(n)] = int(rest[0]), [], []
        elif kind == "edit":
            start, length, clock, _ = rest
            tracks[int(n)][1].append((-1 if start == "-" else int(start), int(length) / int(clock)))
        elif kind == "sample":
            tracks[int(n)][2].append((int(rest[0]), int(rest[2]), int(rest[4])))
    return tracks


def pictures(clip, n, track):
    """When each picture that is shown starts, in seconds, and its hash."""
    text = output("ffmpeg", "-v", "error", "-copyts", "-ignore_editlist", "1", "-i", clip, "-map",
                  f"0:{n}", "-fps_mode", "passthrough", "-enc_time_base", "demux", "-f", "framemd5", "-").decode()
    lines = [line.split(",") for line in text.splitlines() if not line.startswith("#")]
    hashes = {int(line[2]): line[5].strip() for line in lines}
    clock, edits, samples = track
    samples, shown, at = sorted(samples), [], 0
    ends = [pts for pts, *_ in samples[1:]] + [samples[-1][0] + samples[-1][1]]
    for start, length in edits or [(0, 0)]:
        if start >= 0:
            until = start + length * clock if length else float("inf")
            for (pts, *_), end in zip(samples, ends):
                if end > start and pts < until:
                    # Nothing is known of one that can't be decoded, so it can't be the same as another.
                    shown.append((at + max(pts - start, 0) / clock, hashes.get(pts, object())))
        at += length
    return shown


def played_until(clock, edits, samples):
    """When a track ends, in seconds."""
    end = max(pts + duration for pts, duration, _ in samples) / clock
    if not edits:
        return end
    at = 0
    for start, length in edits:
        at += length or end - start / clock
    return min(at, end - edits[-1][0] / clock + at - (edits[-1][1] or at))


def unevenness(clock, edits, samples):
    """How far off ffmpeg can be about when sound starts, in seconds: it takes the packets before that to be
    as long as most are."""
    before = [duration for pts, duration, _ in samples if edits and pts < edits[-1][0]]
    usual = max(set(before), key=before.count, default=0)
    return sum(abs(duration - usual) for duration in before) / clock


def ffmpegs_pictures(clip, n):
    """When ffmpeg says that pictures are shown. One of its H.264 decoders then hides the wrong ones, so
    only the times count."""
    found = probe(clip, "-select_streams", str(n), "-show_entries", "packet=pts_time,flags")["packets"]
    return sorted(float(packet["pts_time"]) for packet in found if "D" not in packet["flags"])


def sound(clip, n, channels, rate):
    """Pieces of sound: when each starts, in seconds, and its samples."""
    samples = array("f")
    samples.frombytes(output("ffmpeg", "-v", "error", "-i", clip, "-map", f"0:{n}", "-f", "f32le", "-"))
    frames = probe(clip, "-select_streams", str(n), "-show_entries", "frame=pts_time,nb_samples")["frames"]
    pieces, at = [], 0
    for frame in frames:
        end = at + frame["nb_samples"] * channels
        # A decoder that still has sound to give at the end does not say when it is.
        when = pieces[-1][0] + len(pieces[-1][1]) / channels / rate if pieces else 0
        pieces.append((float(frame.get("pts_time", when)), samples[at:end]))
        at = end
    return pieces if at == len(samples) else sys.exit(f"{clip}: ffmpeg and ffprobe decode other sound")


class Clip:
    """All that is played of a file."""

    def __init__(self, path):
        self.path = path
        self.streams = probe(path, "-show_streams")["streams"]
        self.pictures, self.sound, tracks = {}, {}, dump(path)
        for stream in self.streams:
            n = stream["index"]
            if stream["codec_type"] == "video":
                self.pictures[n] = pictures(path, n, tracks[n])
            elif stream["codec_type"] == "audio":
                self.sound[n] = sound(path, n, stream["channels"], int(stream["sample_rate"]))
        self.ends = {n: played_until(*track) for n, track in tracks.items()}
        self.uneven = {n: unevenness(*track) for n, track in tracks.items()}
        played = [*self.pictures.values(), *self.sound.values()]
        self.clock = next((tracks[n][0] for n in self.pictures), None)
        self.start = min(pieces[0][0] for pieces in played)


def snapped(clip, time):
    """Where a cut at `time` ends up."""
    if not clip.pictures or time == 0:
        return time
    time = round(time * clip.clock) / clip.clock
    starts = [at - clip.start for at, _ in next(iter(clip.pictures.values()))]
    near = [at for at in starts if -BEFORE <= at - time < AFTER]
    return min(near, key=lambda at: abs(at - time), default=time)


def pictures_differ(source, new, n, start, end):
    all_ = source.pictures[n]
    on = [i for i, (at, _) in enumerate(all_) if at <= start + 1e-6]
    want = [(max(at - start, 0), hash) for at, hash in all_[on[-1] if on else 0:] if at < end - 1e-6]
    have = new.pictures[n]
    if [hash for _, hash in want] != [hash for _, hash in have]:
        return f"track {n} shows {len(have)} pictures, not these {len(want)}"
    if (off := max(abs(x - y) for (x, _), (y, _) in zip(want, have))) > 0.0001:
        return f"track {n} shows a picture {off:.4f} s off"
    if start == 0 and end == float("inf"):
        # What edits go through in the source, they go through in the copy.
        return None
    said = ffmpegs_pictures(new.path, n)
    if len(said) != len(have) or max(abs(x - y) for x, (y, _) in zip(said, have)) > 0.0001:
        return f"ffmpeg says that track {n} shows other pictures"
    return None


def timeline(pieces, rate, channels):
    """All sound of a track from its first sample on, with silence where there is none."""
    all_ = array("f")
    for at, piece in pieces:
        first = max(round((at - pieces[0][0]) * rate), 0) * channels
        all_.extend([0.0] * (first - len(all_)))
        all_[first:] = piece
    return all_


def sound_differs(source, new, n, start, end):
    stream = source.streams[n]
    rate, channels = int(stream["sample_rate"]), stream["channels"]
    slack = 2 / rate + 1e-6
    all_, have = source.sound[n], new.sound[n]
    lasting = lambda piece: len(piece[1]) / channels / rate
    begins, ends = have[0][0], have[-1][0] + lasting(have[-1])
    want = max(all_[0][0] - start, 0), min(source.ends[n], end) - start
    # Of a last packet that an edit cuts off, some decoders give all.
    played = min(all_[-1][0] + lasting(all_[-1]), end) - start
    if abs(begins - want[0]) > slack + new.uneven[n] or min(abs(ends - want[1]), abs(ends - played)) > slack:
        return f"track {n} sounds from {begins:.4f} to {ends:.4f}, not {want[0]:.4f} to {want[1]:.4f}"
    heard, worst = timeline(all_, rate, channels), 0
    for (at, piece), (until, _) in zip(have, [*have[1:], (float("inf"), None)]):
        # Where packets overlap, the later one counts.
        piece = piece[: max(round(min(until - at, len(piece)) * rate), 0) * channels]
        first = round((at + start - all_[0][0]) * rate)

        def off(by):
            there = heard[max(first + by, 0) * channels :][: len(piece)]
            here = piece[max(-first - by, 0) * channels :]
            # What the source ends before was looked at above.
            return max((abs(x - y) for x, y in zip(here, there)), default=0)

        worst = max(worst, min(map(off, range(-2, 3))))
    # An Opus decoder is only near the right values after the 80 ms that it is given.
    most = 0.01 if stream["codec_name"] == "opus" else 0.005
    return f"track {n} sounds different, by {worst:.4f}" if worst > most else None


def differs(source, new, start, end):
    """What of `new` is not what `source` plays from `start` to `end`, if anything."""
    if len(source.streams) != len(new.streams):
        return f"{len(new.streams)} tracks"
    start, end = start + source.start, end + source.start
    problems = [pictures_differ(source, new, n, start, end) for n in source.pictures]
    problems += [sound_differs(source, new, n, start, end) for n in source.sound]
    return next(filter(None, problems), None)


def check(path):
    try:
        return problems_of(path)
    except subprocess.CalledProcessError as error:
        return [f"{Path(error.cmd[0]).name}: {error.stderr.decode().strip().splitlines()[-1]}"]


def problems_of(path):
    source, problems = Clip(path), []
    length = float(probe(path, "-show_format")["format"]["duration"])
    with tempfile.TemporaryDirectory() as folder:
        for i, cut in enumerate([None, *CUTS]):
            new = Path(folder, f"{i}{path.suffix}")
            command = [RMEDIA, "remux" if cut is None else "cut", path, new]
            start, end = (round(part * length, 3) for part in cut or (0, 1))
            name = f"cut {start} to {end}" if cut else "remux"
            if cut:
                command += ["--from", str(start)]
                start = snapped(source, start)
            if cut and cut[1] < 1:
                command += ["--to", str(end)]
                end = snapped(source, end)
            else:
                end = float("inf")
            run = subprocess.run(command, capture_output=True, text=True)
            if run.returncode and run.stderr.strip().endswith(REFUSED):
                return None
            if run.returncode:
                problems.append(f"{name}: {run.stderr.strip().rsplit(': ', 1)[-1]}")
            elif problem := differs(source, Clip(new), start, end):
                problems.append(f"{name}: {problem}")
    return problems


def main():
    clips = sorted(p for p in Path(sys.argv[1]).iterdir() if p.suffix in (".mp4", ".mov"))
    if not clips:
        sys.exit(f"no clips in {sys.argv[1]}")
    with ThreadPoolExecutor(8) as pool:
        results = list(pool.map(check, clips))
    for clip, problems in zip(clips, results):
        outcome = "refused" if problems is None else "; ".join(problems) or "plays the same"
        print(f"{clip.name:<16} {outcome}")
    sys.exit(any(results))


main()
