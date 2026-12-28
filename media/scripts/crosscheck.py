#!/usr/bin/env python3
"""Check raw_dump.py and rmedia against ffprobe, and the container crates against raw_dump.py.

crosscheck.py <folder made by corpus.sh>

ffprobe is the independent reader here: it shares no code with the dump. MP4 and MOV times,
sizes, offsets, key flags and payload hashes must be equal. In Matroska, offsets are not compared and:
- times may differ by 1 ms, because ffprobe takes the codec delay off and rounds;
- later frames of a laced block may differ by 3 ms, because ffprobe drops part of a millisecond per
  frame, at most 8 to a block here. The Rust tests hold those times to the original MP4 instead;
- where a file stores no time, ffprobe may work one out from the codec, so only the rest is
  compared. A time that is stored but that ffprobe lacks is a difference.

One clip is compared less closely, for the reason `compare` gives.

media-isobmff must print the same lines as the dump for every MP4 and MOV clip, in the order of the
file where the dump goes track by track. Its remuxed copy of the clip, the same one written to a file
and to a pipe, must give ffprobe the same tracks and the same packets with edits applied, and the dump
the same frames. Uncompressed sound is compared as a whole there, since the copy may divide it into
packets elsewhere. A clip whose sound comes in groups of samples must be refused.

media-matroska must print the same lines as the dump for every Matroska clip. Its copies of the clip,
one written to a file and one to a pipe, must give ffprobe the same packets as the clip does, and
itself the same tracks and frames, in all but where they are. The same goes for what `rmedia remux` makes
of it, and `rmedia extract` of each track. Only for a track of untimed.mkv is ffprobe not asked: it works
out the times that are missing there, and gets others for the first frames if there is no video.

`rmedia inspect --json` must agree with ffprobe on how long the file plays, and on each track's kind,
picture size, sample rate and channels. For MP4 and MOV it must also agree on when each track starts and
how long it plays. Times may differ by 1.5 ms, for ffprobe rounds edits to the track's clock. Lengths in
vfr.mp4 are not compared: its edit runs past its last frame, and only ffprobe stops at that.
"""

from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ISOBMFF = (".mp4", ".mov")


def output(*command):
    return subprocess.run(command, capture_output=True, text=True, check=True).stdout


def ours(clip):
    text = output(sys.executable, HERE / "raw_dump.py", clip)
    data, delay, prefix, tracks = clip.read_bytes(), {}, {}, {}
    for line in text.splitlines():
        kind, n, *rest = line.split(" ")
        if kind == "track":
            fields = dict(f.split("=") for f in rest[1:])
            prefix[int(n)] = bytes.fromhex(fields.get("prefix", ""))
            delay[int(n)], tracks[int(n)] = int(fields.get("delay", 0)), []
        elif kind == "sample":
            pts, dts, _, key, offset, size, _ = rest
            at = int(offset)
            frame = prefix[int(n)] + data[at : at + int(size)]
            when = None if pts == "-" else int(pts) - delay[int(n)]
            tracks[int(n)].append((when, dts, key == "1", at, hashlib.md5(frame).hexdigest()))
    return tracks


def theirs(clip):
    command = ["ffprobe", "-v", "error", "-of", "json", "-show_entries",
               "packet=stream_index,pts,dts,pos,flags,data_hash", "-show_data_hash", "md5"]
    command += ["-ignore_editlist", "1"] if clip.suffix in ISOBMFF else []
    found = json.loads(subprocess.run([*command, clip], capture_output=True, check=True).stdout)
    tracks = {}
    for p in found["packets"]:
        tracks.setdefault(p["stream_index"], []).append(
            (p.get("pts"), str(p.get("dts")), "K" in p["flags"], int(p["pos"]),
             p["data_hash"].removeprefix("MD5:")))
    return tracks


def example(name, *arguments):
    return output(HERE / "../../target/debug/examples" / name, *arguments)


def packets(clip):
    """What ffprobe says of each packet, except for where it is."""
    return output("ffprobe", "-v", "error", "-of", "json", "-show_data_hash", "md5", "-show_entries",
                  "packet=stream_index,pts,dts,duration,size,flags,data_hash:packet_side_data", clip)


def frames(clip):
    """What media-matroska lists, except for the offsets."""
    lines = [line.split(" ") for line in example("list", clip).splitlines()]
    return [line[:6] + line[7:] if line[0] == "sample" else line for line in lines]


def streams(clip):
    """What ffprobe says of each track, except for what follows from the file's layout."""
    found = json.loads(output(
        "ffprobe", "-v", "error", "-of", "json", "-show_data_hash", "md5", "-show_entries",
        "stream=index,id,codec_name,codec_tag_string,profile,time_base,start_pts,width,height,sample_rate,"
        "channels,extradata_hash,sample_aspect_ratio:stream_tags:stream_disposition:stream_side_data", clip))
    return found["streams"]


def remuxed(clip):
    """Tracks, edits and samples of a clip for comparing with its copy: without offsets, and with
    uncompressed sound as one run of bytes."""
    data, plain, samples = clip.read_bytes(), {}, {}
    for line in output(sys.executable, HERE / "raw_dump.py", clip).splitlines():
        kind, n, *rest = line.split(" ")
        if kind == "sample":
            pts, dts, duration, key, offset, size, _ = rest
            frame = data[int(offset) : int(offset) + int(size)]
            samples.setdefault(n, []).append((int(pts), int(dts), int(duration), key, frame))
    sound = {str(s["index"]) for s in streams(clip) if s["codec_name"].startswith("pcm_")}
    for n, list_ in samples.items():
        base = list_[0][1]
        if n in sound:
            plain[n] = (sum(s[2] for s in list_), b"".join(s[4] for s in list_))
        else:
            plain[n] = [(s[0] - base, s[1] - base, *s[2:]) for s in list_]
    return plain


def shown(clip):
    """What ffprobe says of packets once edits are applied. Uncompressed sound may be divided into
    others, so of that only the first time counts, and the bytes are compared elsewhere."""
    sound = {s["index"] for s in streams(clip) if s["codec_name"].startswith("pcm_")}
    tracks = {}
    for packet in json.loads(packets(clip))["packets"]:
        tracks.setdefault(packet["stream_index"], []).append(packet)
    for list_ in tracks.values():
        # Where the last frame is short, ffprobe adds how much to discard, but not if it comes from a
        # fragment. Its duration, compared as well, says the same.
        for data in list_[-1].get("side_data_list", []):
            data.pop("discard_padding", None)
        if not any(data.get("skip_samples") for data in list_[-1].get("side_data_list", [])):
            list_[-1].pop("side_data_list", None)
    return {n: list_[0]["pts"] if n in sound else list_ for n, list_ in tracks.items()}


def remux_differs(clip):
    """What is wrong with a remuxed copy of a clip, if anything."""
    with tempfile.TemporaryDirectory() as folder:
        file, pipe = Path(folder, "file" + clip.suffix), Path(folder, "pipe" + clip.suffix)
        remux = HERE / "../../target/debug/examples/remux_mp4"
        with pipe.open("wb") as out:
            runs = [subprocess.run([remux, clip, file], stderr=subprocess.PIPE, text=True),
                    subprocess.run([remux, clip, "-"], stdout=out, stderr=subprocess.PIPE, text=True)]
        if clip.stem == "ima_classic":
            refused = all(run.returncode and "Grouped" in run.stderr for run in runs)
            return None if refused else "sound in groups was not refused"
        for run in runs:
            if run.returncode or run.stderr:
                return f"the remuxed copy is not whole: {run.stderr.strip()}"
        if file.read_bytes() != pipe.read_bytes():
            return "the copies to a file and a pipe differ"
        for name, of in (("tracks", streams), ("packets", shown), ("frames", remuxed)):
            if of(file) != of(clip):
                return f"the remuxed copy has other {name}"
        lines = sorted(example("list_mp4", file).splitlines(), key=lambda line: int(line.split(" ")[1]))
        if lines != output(sys.executable, HERE / "raw_dump.py", file).splitlines():
            return "media-isobmff differs from the dump on the remuxed copy"
    return None


def isobmff_differs(clip):
    """What media-isobmff gets wrong about a clip, if anything."""
    lines = example("list_mp4", clip).splitlines()
    by_track = sorted(lines, key=lambda line: int(line.split(" ")[1]))
    if by_track != output(sys.executable, HERE / "raw_dump.py", clip).splitlines():
        return "media-isobmff differs from the dump"
    return remux_differs(clip)


def matroska_differs(clip):
    """What media-matroska gets wrong about a clip, if anything."""
    if example("list", clip) != output(sys.executable, HERE / "raw_dump.py", clip):
        return "media-matroska differs from the dump"
    with tempfile.TemporaryDirectory() as folder:
        file, pipe = Path(folder, "file.mkv"), Path(folder, "pipe.mkv")
        copy = HERE / "../../target/debug/examples/copy"
        with pipe.open("wb") as out:
            runs = [subprocess.run([copy, clip, file], stderr=subprocess.PIPE, text=True),
                    subprocess.run([copy, clip, "-"], stdout=out, stderr=subprocess.PIPE, text=True)]
        for run in runs:
            if run.returncode or run.stderr:
                return f"the copy is not whole: {run.stderr.strip()}"
        for copy in (file, pipe):
            if packets(copy) != packets(clip):
                return f"ffprobe finds other packets in the copy ({copy.stem})"
            if frames(copy) != frames(clip):
                return f"media-matroska finds other frames in the copy ({copy.stem})"
        rmedia = HERE / "../../target/debug/rmedia"
        whole = Path(folder, "whole" + clip.suffix)
        output(rmedia, "remux", clip, whole)
        if packets(whole) != packets(clip) or frames(whole) != frames(clip):
            return "rmedia remux makes something else of it"
        listed = json.loads(packets(clip))["packets"]
        for n in {packet["stream_index"] for packet in listed}:
            part = Path(folder, f"track{n}" + clip.suffix)
            output(rmedia, "extract", clip, part, "--track", str(n))
            expected = [{**packet, "stream_index": 0} for packet in listed if packet["stream_index"] == n]
            same = clip.stem == "untimed" or json.loads(packets(part))["packets"] == expected
            of_track = [[line[0], "0", *line[2:]] for line in frames(clip) if line[1] == str(n)]
            if not same or frames(part) != of_track:
                return f"rmedia extract makes something else of track {n}"
    return None


def description_differs(clip):
    """What rmedia says of a clip that ffprobe does not, if anything."""
    said = json.loads(output(HERE / "../../target/debug/rmedia", "inspect", "--json", clip))
    found = json.loads(output("ffprobe", "-v", "error", "-of", "json", "-show_format", "-show_streams", clip))
    if len(said["tracks"]) != len(found["streams"]):
        return "rmedia finds other tracks"

    def far(ours, theirs):
        return ours is None or theirs is None or abs(ours["seconds"] - float(theirs)) > 0.0015

    overrun = clip.name == "vfr.mp4"
    if not overrun and far(said["length"], found["format"].get("duration")):
        return f"rmedia says it plays {said['length']}, ffprobe {found['format'].get('duration')}"
    for track, stream in zip(said["tracks"], found["streams"]):
        setup = track["setups"][0]
        facts = track["kind"], setup["width"], setup["height"], setup["sample_rate"], setup["channels"]
        rate = stream.get("sample_rate")
        others = (stream["codec_type"], stream.get("width"), stream.get("height"), rate and float(rate),
                  stream.get("channels"))
        if facts != others:
            return f"rmedia says track {track['index']} is {facts}, ffprobe {others}"
        for ours, theirs in (("start", "start_time"), ("length", "duration")):
            if ours == "length" and overrun:
                continue
            if clip.suffix in ISOBMFF and far(track[ours], stream.get(theirs)):
                return f"rmedia gives track {track['index']} the {ours} {track[ours]}, ffprobe {stream.get(theirs)}"
    return None


def compare(clip):
    """The first difference in a clip, or None, and how many packets were compared."""
    a, b = ours(clip), theirs(clip)
    if clip.stem == "ima_classic":
        # ffprobe joins up to 16 coded blocks here, so only their starts can be compared with it.
        # The blocks themselves must be those of the clip this was made from.
        if a != ours(clip.with_stem("ima")):
            return "other blocks than in ima.mov", 0
        starts = {p[3] for p in b[0]}
        a, b = {0: [p[:4] for p in a[0] if p[3] in starts]}, {0: [p[:4] for p in b[0]]}
    if {n: len(p) for n, p in a.items()} != {n: len(p) for n, p in b.items()}:
        return f"packet counts differ: {[len(p) for p in a.values()]} {[len(p) for p in b.values()]}", 0
    differs = isobmff_differs if clip.suffix in ISOBMFF else matroska_differs
    if problem := differs(clip) or description_differs(clip):
        return problem, 0
    count = 0
    for n in a:
        for i, (x, y) in enumerate(zip(a[n], b[n])):
            count += 1
            if clip.suffix in ISOBMFF:
                same = x == y
            else:
                laced = i > 0 and y[3] == b[n][i - 1][3]
                untimed = x[0] is None or y[0] is None
                apart = abs(x[0] - y[0] * 1_000_000) if not untimed else 0
                missed = x[0] is not None and y[0] is None
                same = not missed and apart <= (3_000_000 if laced else 1_000_000) and (x[2], x[4]) == (y[2], y[4])
            if not same:
                return f"track {n} packet {i}: dump {x}, ffprobe {y}", count
    return None, count


def main():
    clips = sorted(p for p in Path(sys.argv[1]).iterdir() if p.suffix in (*ISOBMFF, ".mkv", ".webm"))
    if not clips:
        sys.exit(f"no clips in {sys.argv[1]}")
    build = ["cargo", "build", "--quiet", "--manifest-path", HERE / "../../Cargo.toml",
             "--target-dir", HERE / "../../target"]
    subprocess.run([*build, "-p", "media-isobmff", "-p", "media-matroska", "--examples"], check=True)
    subprocess.run([*build, "-p", "media-cli"], check=True)
    with ThreadPoolExecutor(8) as pool:
        results = list(pool.map(compare, clips))
    for clip, (problem, count) in zip(clips, results):
        print(f"{clip.name:<16} {problem or f'{count} packets agree'}")
    sys.exit(any(problem for problem, _ in results))


main()
