#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Check subtitle export against FFmpeg and MKVToolNix, without downloaded files."""

import argparse
import hashlib
import html
import json
from pathlib import Path
import subprocess
import tempfile

# Milliseconds on the source clock. The two tracks overlap each other and themselves.
TRACKS = (
    (
        (125, 2500, "North & south\n雪"),
        (1500, 2000, "Hello, world"),
        (3025, 4500, "Later 🕒"),
        (3599998, 3600001, "Hour"),
    ),
    (
        (0, 1000, "Première"),
        (1000, 1400, "<i>déjà</i> &amp;"),
        (1400, 1800, "123"),
        (1800, 2000, "vers --> la fin"),
    ),
)


def run(*args, data=None):
    result = subprocess.run(args, input=data, capture_output=True, timeout=30)
    if result.returncode:
        raise RuntimeError(f"{args!r}: {result.stderr.decode(errors='replace')}")
    return result.stdout


def stamp(ms):
    hours, rest = divmod(ms, 3600000)
    minutes, rest = divmod(rest, 60000)
    seconds, millis = divmod(rest, 1000)
    return f"{hours:02}:{minutes:02}:{seconds:02},{millis:03}"


def write_subrip(path, cues):
    path.write_text("".join(
        f"{i}\n{stamp(a)} --> {stamp(b)}\n{body}\n\n"
        for i, (a, b, body) in enumerate(cues, 1)
    ), encoding="utf-8")


def make_tracks(folder):
    tracks = []
    for number, cues in enumerate(TRACKS):
        path = folder / f"track-{number}.srt"
        write_subrip(path, cues)
        tracks.append(path)
    ffmpeg = folder / "ffmpeg.mkv"
    mkvmerge = folder / "mkvmerge.mkv"
    run("ffmpeg", "-nostdin", "-v", "error", "-i", tracks[0], "-i", tracks[1],
        "-map", "0:s", "-map", "1:s", "-c", "copy", ffmpeg)
    run("mkvmerge", "-q", "-o", mkvmerge, *tracks)
    return ffmpeg, mkvmerge


def packets(path, track=0):
    doc = json.loads(run(
        "ffprobe", "-v", "error", "-select_streams", f"s:{track}", "-show_packets",
        "-show_entries", "packet=pts,duration,data_hash:stream=time_base",
        "-show_data_hash", "sha256", "-of", "json", path,
    ))
    assert doc["streams"] == [{"time_base": "1/1000"}], (path, track, doc)
    return [(p["pts"], p["pts"] + p["duration"], p["data_hash"]) for p in doc["packets"]]


def expected(cues, ext, start, stop):
    result = []
    for a, b, body in cues:
        if max(a, start) >= min(b, stop):
            continue
        if ext == "vtt":
            body = html.escape(body, quote=False)
        digest = "SHA256:" + hashlib.sha256(body.encode()).hexdigest()
        result.append((max(a, start) - start, min(b, stop) - start, digest))
    return result


def duration(ms):
    return {"secs": ms // 1000, "nanos": ms % 1000 * 1000000}


def check(binary, source, number, cues):
    original = expected(cues, "srt", 0, 3600001)
    # mkvmerge can use CRLF within a cue. Both forms must become LF on export.
    crlf = [(a, b, body.replace("\n", "\r\n")) for a, b, body in cues]
    got = packets(source, number)
    assert got in (original, expected(crlf, "srt", 0, 3600001)), (source, number, got)
    recovered = source.with_suffix(f".{number}.mkvextract.srt")
    run("mkvextract", source, "tracks", f"{number}:{recovered}")
    assert packets(recovered) == original, recovered
    return exports(binary, source, number, cues)


def exports(binary, source, number, cues):
    count = 0
    for ext in ("srt", "vtt"):
        for start, stop in ((0, 3600001), (500, 1750), (1000, 1800)):
            want = expected(cues, ext, start, stop)
            out = source.with_suffix(f".{number}.{start}.{ext}")
            options = ["--track", str(number)]
            if start:
                options.extend(["--from", str(start / 1000), "--to", str(stop / 1000)])
            args = (binary, "extract", source, out, *options)
            saved = out.with_suffix(f".{ext}.json")
            saved.write_bytes(run(*args, "--plan", "--json"))
            plan = json.loads(saved.read_bytes())["expected"]
            assert not out.exists() and plan["cues"] == len(want), plan
            assert plan["track"] == number and plan["first"] == duration(want[0][0]), plan
            assert plan["end"] == duration(max(b for _, b, _ in want)), plan
            if start:
                run(binary, "run", saved)
            else:
                run(*args)
            got = packets(out)
            assert got == want, (out, got, want)
            data = run(binary, "extract", "-", "-", "--as", ext, *options,
                       data=source.read_bytes())
            assert data == out.read_bytes() and len(data) == plan["bytes"], out
            count += len(got)
    return count


def late_error(binary, source):
    data = source.read_bytes()
    assert data.count(b"Later") == 1
    invalid = data.replace(b"Later", b"L\xffter")
    options = ["--track", "0", "--to", "1"]
    path = source.with_suffix(".bad.srt")
    for output in ([path], ["-", "--as", "vtt"]):
        result = subprocess.run(
            [binary, "extract", "-", *output, *options],
            input=invalid, capture_output=True, timeout=30,
        )
        assert result.returncode > 0 and b"UTF-8" in result.stderr, result.stderr
        assert not result.stdout and not path.exists()


def timed_text(binary, folder):
    """Read FFmpeg's tx3g samples in ordinary, copied and fragmented movies."""
    cues = ((0, 1125, TRACKS[0][0][2]), *TRACKS[0][1:3])
    raw = folder / "speech.srt"
    write_subrip(raw, cues)
    base = folder / "ordinary.mp4"
    copied = folder / "delayed.mp4"
    fragmented = folder / "fragments.mp4"
    ffmpeg = ("ffmpeg", "-nostdin", "-v", "error")
    encode = (*ffmpeg, "-i", raw, "-c:s", "mov_text")
    run(*encode, base)
    # A stream copy can append a second bitrate box to the description.
    run(*ffmpeg, "-itsoffset", "0.375", "-i", base, "-c:s", "copy", copied)
    run(*encode, "-movflags", "+empty_moov+default_base_moof",
        "-frag_duration", "1000000", fragmented)
    assert fragmented.read_bytes().count(b"moof") > 1
    count = 0
    for movie, delay in [(base, 0), (copied, 375), (fragmented, 0)]:
        shifted = [(a + delay, b + delay, s) for a, b, s in cues]
        reference = movie.with_suffix(".ffmpeg.srt")
        run(*ffmpeg, "-i", movie, "-c:s", "srt", reference)
        assert packets(reference) == expected(shifted, "srt", 0, 6000), reference
        count += exports(binary, movie, 0, shifted)
        late_error(binary, movie)

    raw = folder / "styled.srt"
    styled = folder / "styled.mp4"
    write_subrip(raw, [(0, 1000, "Hello, <i>world</i>")])
    run(*ffmpeg, "-i", raw, "-c:s", "mov_text", styled)
    assert b"styl" in styled.read_bytes()
    denied = subprocess.run(
        [binary, "extract", styled, "-", "--subtitles", "--as", "vtt"],
        capture_output=True, timeout=30,
    )
    assert denied.returncode > 0 and not denied.stdout and b"modifiers" in denied.stderr
    return count


def native_webvtt(binary, folder):
    """Compare stored global blocks, additions and relative inline timestamps."""
    header = """WEBVTT

REGION
id:bottom
width:80%
lines:2
regionanchor:0%,100%
viewportanchor:5%,95%
scroll:up

STYLE
::cue {color: lime}

"""
    body = """00:00:00.250 --> 00:00:01.500 region:bottom
Hello.

NOTE Back to <main>

tag-2
00:00:01.500 --> 00:00:02.200 align:start line:-2
<v Alice>North &amp; <00:01.750><i>south</i></v>
雪

"""
    source = folder / "native.vtt"
    movie = folder / "native.mkv"
    reference = folder / "extracted.vtt"
    source.write_text(header + body, encoding="utf-8")
    run("mkvmerge", "-q", "-o", movie, source)
    run("mkvextract", movie, "tracks", f"0:{reference}")
    whole = run(binary, "extract", movie, "-", "--subtitles", "--as", "vtt")
    # mkvextract adds a BOM and ends with a single newline.
    expected = reference.read_text(encoding="utf-8-sig").rstrip("\n")
    assert whole.decode().rstrip("\n") == expected, whole
    assert expected == (header + body).replace("<00:01.750>", "<00:00:01.750>").rstrip("\n")
    clip = folder / "clip.vtt"
    args = (binary, "extract", movie, clip, "--track", "0", "--from", "1.55", "--to", "1.95")
    saved = folder / "subtitles.json"
    saved.write_bytes(run(*args, "--plan", "--json"))
    assert not clip.exists()
    run(binary, "run", saved)
    want = header + """NOTE Back to <main>

tag-2
00:00:00.000 --> 00:00:00.400 align:start line:-2
<v Alice>North &amp; <00:00:00.200><i>south</i></v>
雪

"""
    assert clip.read_bytes() == want.encode(), clip.read_bytes()
    for options, message in [
        (["--as", "srt"], b"preserve"),
        (["--as", "vtt", "--from", "1.75"], b"clips a WebVTT"),
    ]:
        denied = subprocess.run(
            [binary, "extract", movie, "-", "--subtitles", *options],
            capture_output=True, timeout=30,
        )
        assert denied.returncode > 0 and not denied.stdout and message in denied.stderr


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rmedia", type=Path)
    binary = parser.parse_args().rmedia.resolve(strict=True)
    count = 0
    with tempfile.TemporaryDirectory() as tmp:
        for source in make_tracks(Path(tmp)):
            for number, cues in enumerate(TRACKS):
                count += check(binary, source, number, cues)
            late_error(binary, source)
        native_webvtt(binary, Path(tmp))
        mp4 = timed_text(binary, Path(tmp))
    print(f"Verified {count} Matroska and {mp4} MP4 cues plus native WebVTT and clip replay.")


if __name__ == "__main__":
    main()
