#!/usr/bin/env python3
"""Check with ffmpeg that what `rmedia cut` makes of Matroska and WebM files is right.

cutcheck_matroska.py <folder with MKV and WebM clips, or a file that lists them>

These files can't hide anything, so a cut starts with the keyframe before it. Each clip is cut between
several times. ffprobe lists the packets of the source and of the new file, and ffmpeg decodes both:
- the new file must start where the cut does, or with the last keyframe before that. A keyframe that is on
  when the cut starts has to start there;
- all pictures from there to the end of the cut must be there, each the same to the bit and at the same time.
  More at the end are right only if a picture in the cut is stored after one of them;
- all packets of sound that start in that time must be there, and no others;
- all subtitles that are on at some time in it must be there.

Which packets those are is worked out here, from times that ffprobe rounds to a microsecond.
"""

from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

RMEDIA = Path(__file__).resolve().parent / "../../target/release/rmedia"
BEFORE, AFTER = 0.0005, 0.001
SLACK = 2e-6
# ffprobe rounds times of sound to milliseconds after it has taken off the delay, and works out those of
# later packets in a block.
SOUND = 0.0011
# Parts of the length to cut between.
CUTS = [(0.0, 0.5), (0.3, 0.7), (0.47, 1.0), (0.81, 0.86)]


def output(*command):
    return subprocess.run(command, capture_output=True, check=True).stdout


def codecs():
    """What this ffmpeg can decode of video."""
    lines = output("ffmpeg", "-v", "quiet", "-decoders").decode().splitlines()
    lines = [line for line in lines if line.startswith(" V")]
    return {name for line in lines for name in (line.split()[1], line.split()[-1].rstrip(")"))}


DECODED = codecs()


class Packet:
    def __init__(self, found):
        self.at = float(found["pts_time"])
        self.lasts = float(found.get("duration_time", 0))
        self.key = "K" in found["flags"]
        self.hash = found["data_hash"]
        self.block = found["pos"]


class Clip:
    def __init__(self, path):
        self.path = path
        shown = ("packet=stream_index,pts_time,duration_time,flags,data_hash,pos:"
                 "stream=index,codec_type,codec_name,sample_rate,initial_padding")
        found = json.loads(output("ffprobe", "-v", "error", "-of", "json", "-show_data_hash", "md5",
                                  "-show_entries", shown, path))
        self.kinds = [stream["codec_type"] for stream in found["streams"]]
        self.codecs = [stream.get("codec_name") for stream in found["streams"]]
        self.delays = [stream.get("initial_padding", 0) / int(stream.get("sample_rate", 1))
                       for stream in found["streams"]]
        self.packets = [[] for _ in self.kinds]
        for packet in found["packets"]:
            if "pts_time" in packet:
                self.packets[packet["stream_index"]].append(Packet(packet))
        # ffprobe has taken off how much sound a decoder drops at the start, which was stored later.
        starts = [(min(packet.at for packet in track) + delay, delay)
                  for track, delay in zip(self.packets, self.delays) if track]
        # Where there is a delay, that is not exact.
        first = min(at for at, _ in starts)
        self.start = min((at for at, delay in starts if not delay and at < first + SOUND), default=first)
        self.end = max(packet.at + packet.lasts for track in self.packets for packet in track)

    def pictures(self, n):
        """When each picture is shown, in microseconds, and its hash."""
        text = output("ffmpeg", "-v", "quiet", "-copyts", "-i", self.path, "-map", f"0:{n}", "-fps_mode",
                      "passthrough", "-enc_time_base", "1:1000000", "-f", "framemd5", "-").decode()
        lines = [line.split(",") for line in text.splitlines() if not line.startswith("#")]
        return {int(line[2]): line[5].strip() for line in lines}


def snapped(clip, time):
    if time == 0:
        return clip.start
    time += clip.start
    video = [n for n, kind in enumerate(clip.kinds) if kind == "video"]
    starts = [packet.at for packet in clip.packets[video[0]]] if video else []
    near = [at for at in starts if -BEFORE - SLACK <= at - time < AFTER - SLACK]
    return min(near, key=lambda at: abs(at - time), default=time)


def start_of(track, start):
    """When a cut at `start` has to start for this track, and the index of its first packet."""
    on = max((i for i, packet in enumerate(track) if packet.at <= start + SLACK),
             key=lambda i: (track[i].at, i), default=None)
    if on is None:
        return None
    if all(packet.at <= start + SLACK for packet in track) and track[on].lasts and \
            track[on].at + track[on].lasts <= start + SLACK:
        return None
    keys = [i for i in range(on + 1) if track[i].key and track[i].at <= track[on].at]
    if not keys:
        return min(packet.at for packet in track), 0
    key = max(keys, key=lambda i: (track[i].at, i))
    return (start, key) if key == on else (track[key].at, key)


def wanted_pictures(track, first, start, end):
    """The packets of a video track, and when they stop."""
    left = [packet for i, packet in enumerate(track)
            if i == first or i > first and packet.at >= start - SLACK]
    count = max((i + 1 for i, packet in enumerate(left) if packet.at < end - SLACK), default=0)
    while count < len(left) and max((p.at for p in left[:count]), default=start) > min(p.at for p in left[count:]):
        count += 1
    latest = max((packet.at for packet in left[:count]), default=start)
    if latest >= end - SLACK:
        end = min((p.at for p in left[count:]), default=max(p.at + p.lasts for p in track))
    return left[:count], end


def differs(source, new, start, end):
    video = [n for n, kind in enumerate(source.kinds) if kind == "video"]
    firsts = [found for n in video if (found := start_of(source.packets[n], start))]
    begins = firsts[0][0] if firsts else start
    ends, want = end, {}
    for n in video:
        track = source.packets[n]
        found = start_of(track, begins)
        lower, first = found or (begins, 0)
        if found and lower < begins - SLACK:
            later = [i for i, p in enumerate(track) if p.key and p.at >= begins - SLACK]
            lower, first = (track[later[0]].at, later[0]) if later else (begins, 0)
        want[n], until = wanted_pictures(track, first if found else -1, lower, end)
        if want[n]:
            ends = max(ends, until)
    for n, kind in enumerate(source.kinds):
        track = source.packets[n]
        if kind == "subtitle":
            want[n] = [p for p in track if p.at < ends - SLACK and
                       (p.at >= begins - SLACK or p.at + p.lasts > begins + SLACK)]
        elif kind != "video":
            # Several packets can be in one block, which only has a time for the first.
            blocks = {}
            for packet in track:
                blocks.setdefault(packet.block, packet.at)
            heard = begins - source.delays[n]
            want[n], more = ([p for p in track if heard - SOUND / 2 <= blocks[p.block] < until]
                             for until in (ends - SOUND / 2, ends + SOUND / 2))
            # A packet that ffprobe says starts right at the end may do so just before.
            if n < len(new.packets) and len(new.packets[n]) == len(more):
                want[n] = more
    # Tracks that have nothing then are left out.
    kept = [n for n in range(len(source.kinds)) if want[n]]
    if [source.kinds[n] for n in kept] != new.kinds:
        return f"{new.kinds}, not {[source.kinds[n] for n in kept]}"
    for place, n in enumerate(kept):
        have = new.packets[place]
        if [packet.hash for packet in have] != [packet.hash for packet in want[n]]:
            return f"track {n} has {len(have)} packets, not these {len(want[n])}"
        early = source.delays[n]
        slack = SOUND if source.kinds[n] == "audio" else SLACK
        off = max(abs(max(old.at, begins - early) - begins - packet.at) for old, packet in zip(want[n], have))
        if off > slack:
            return f"track {n} is {off:.6f} s off"
        if source.kinds[n] != "video" or source.codecs[n] not in DECODED:
            continue
        shown, there = source.shown(n), new.pictures(place)
        shift = round(begins * 1e6)
        # The first may have been moved, and a decoder may leave out the last ones of the source.
        for i, (at, picture) in enumerate(sorted(there.items())):
            near = [shown[at + shift + by] for by in range(-2, 3) if at + shift + by in shown]
            if i > 0 and near and picture not in near:
                return f"track {n} shows another picture at {at / 1e6}"
        starts = max(want[n][0].at * 1e6 - 2, shift)
        due = {at - shift for at in shown if starts <= at < end * 1e6 - 2}
        missing = [at for at in due if not any(at + by in there for by in range(-2, 3))]
        if missing:
            return f"track {n} shows no picture at {min(missing) / 1e6}"
    return None


class Source(Clip):
    def __init__(self, path):
        super().__init__(path)
        self.known = {}

    def shown(self, n):
        if n not in self.known:
            self.known[n] = self.pictures(n)
        return self.known[n]


def check(path):
    try:
        return problems_of(path)
    except subprocess.CalledProcessError as error:
        lines = error.stderr.decode().strip().splitlines() or ["failed"]
        return [f"{Path(error.cmd[0]).name}: {lines[-1]}"]


def problems_of(path):
    source, problems = Source(path), []
    length = source.end - source.start
    with tempfile.TemporaryDirectory() as folder:
        for i, cut in enumerate(CUTS):
            new = Path(folder, f"{i}{path.suffix}")
            start, end = (round(part * length, 3) for part in cut)
            command = [RMEDIA, "cut", path, new, "--from", str(start)]
            name = f"cut {start} to {end}"
            if cut[1] < 1:
                command += ["--to", str(end)]
                end = snapped(source, end)
            else:
                end = float("inf")
            run = subprocess.run(command, capture_output=True, text=True)
            if run.returncode:
                problems.append(f"{name}: {run.stderr.strip().rsplit(': ', 1)[-1]}")
            elif problem := differs(source, Clip(new), snapped(source, start), end):
                problems.append(f"{name}: {problem}")
    return problems


def main():
    where = Path(sys.argv[1])
    listed = where.iterdir() if where.is_dir() else map(Path, where.read_text().split())
    clips = sorted(path for path in listed if re.fullmatch(r"\.mk[va]|\.webm", path.suffix))
    if not clips:
        sys.exit(f"no clips in {where}")
    with ThreadPoolExecutor(8) as pool:
        results = list(pool.map(check, clips))
    for clip, problems in zip(clips, results):
        print(f"{clip.name:<24} {'; '.join(problems) or 'right'}")
    sys.exit(any(results))


main()
