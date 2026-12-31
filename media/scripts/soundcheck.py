#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av", "numpy", "pillow"]
# ///
"""Check copied sound in `rmedia convert --video CODEC --audio copy`.

Pass the path of the release rmedia binary. Work on the shipped clips and
temporary output only. Check the edit list against decoded source samples
even when the player itself implements different end trimming.
"""

from argparse import ArgumentParser
from fractions import Fraction
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory

import av
import numpy as np

from thumbcheck import edit_lists, single_edit

CLIPS = Path(__file__).resolve().parents[1] / "media/tests/clips"


def packets(path):
    """Read every stored packet, including any hidden by an MP4 edit."""
    options = {"ignore_editlist": "1"} if path.suffix == ".mp4" else {}
    with av.open(str(path), options=options) as movie:
        tracks = [[] for _ in movie.streams]
        for packet in movie.demux():
            if not packet.size:
                continue
            body = bytes(packet)
            if packet.stream.type == "video":
                clock = packet.time_base
                body = (packet.pts * clock, packet.dts * clock if packet.dts is not None else None,
                        packet.duration * clock, packet.is_keyframe, body)
            tracks[packet.stream.index].append(body)
        return tracks


def decoded(path, index, *, raw=False, source=False):
    """Mono samples and their positions on the sample clock, preserving gaps."""
    with av.open(str(path), options={"ignore_editlist": "1"} if raw else {}) as movie:
        stream = movie.streams[index]
        codec, rate = stream.codec_context.name, stream.codec_context.sample_rate
        frames = list(movie.decode(stream))
        assert frames and all(not f.is_corrupt and len(f.layout.channels) == 1 for f in frames)
        values = np.concatenate([f.to_ndarray().ravel() for f in frames])
        positions = np.arange(len(values))
        offset = 0
        shift = round(frames[0].pts * frames[0].time_base * rate)
        for frame in frames:
            # Matroska rounds the start of each packet to milliseconds.
            at = round(frame.pts * frame.time_base * rate)
            if path.suffix == ".mp4" or abs(at - offset - shift) > frame.time_base * rate:
                shift = at - offset
            positions[offset:offset + frame.samples] += shift
            offset += frame.samples
        if stream.duration and (source or raw):
            # Fragmented AAC can have a short final packet without an edit.
            stop = round((stream.start_time + stream.duration) * stream.time_base * rate)
            keep = positions < stop
            positions, values = positions[keep], values[keep]
        return codec, rate, positions, values.astype(np.float64)


def compare(want, got, approximate):
    if not approximate:
        np.testing.assert_array_equal(want, got)
        return
    # Starting Opus with bounded preroll can change the synthesis state.
    # Demand both low relative error and a better match at zero lag.
    error = np.linalg.norm(want - got)
    assert error < 0.04 * np.linalg.norm(want), error / np.linalg.norm(want)
    for delta in (-1, 1):
        assert error < np.linalg.norm(want - np.roll(got, delta))


def check(source, made, i, cut, edit, warning):
    codec, rate, positions, samples = decoded(source, i, source=True)
    start, end = (0, int(positions[-1]) + 1)
    if cut:
        start = cut[0] * rate // 1000
        if cut[1] is not None:
            end = cut[1] * rate // 1000
    selected = (start <= positions) & (positions < end)
    when, want = positions[selected] - start, samples[selected]
    assert len(want)

    # Apply the stored movie edits ourselves. Check every decoded sample at
    # its intended time, including any gap inside the first AAC packet.
    wait, skip, length = edit
    assert wait * rate == when[0], (edit, when[0])
    if length is not None:
        assert (wait + length) * rate == when[-1] + 1
    actual, hz, at, data = decoded(made, i, raw=True)
    assert (actual, hz) == (codec, rate)
    keep = at >= skip * rate
    if length is not None:
        keep &= at < (skip + length) * rate
    np.testing.assert_array_equal(at[keep] + int((wait - skip) * rate), when)
    approximate = codec == "opus" and bool(start)
    compare(want, data[keep], approximate)

    # Also check the player's interpretation. Some readers clamp the end of
    # a delayed track to its unedited duration. Only a reported tail may differ.
    _, _, at, data = decoded(made, i)
    common = min(len(want), len(data))
    if len(want) != len(data):
        assert warning and abs(len(want) - len(data)) <= 1024, (len(want), len(data))
    np.testing.assert_array_equal(at[:common], when[:common])
    compare(want[:common], data[:common], approximate)
    return len(want), len(want) != len(data)


def test(exe, folder, source, cut, video):
    before = packets(source)
    movie, silent = folder / "movie.mp4", folder / "silent.mp4"
    flags = []
    if cut:
        flags = ["--from", str(cut[0] / 1000)]
        if cut[1] is not None:
            flags.extend(["--to", str(cut[1] / 1000)])
    log = run([exe, "convert", source, movie, "--video", video, "--audio", "copy", *flags],
              capture_output=True, text=True, check=True)
    run([exe, "convert", source, silent, "--video-only", video, *flags],
        capture_output=True, check=True)
    after = packets(movie)
    assert len(after) == len(before)
    assert after[0] == packets(silent)[0]
    timeline = edit_lists(movie)
    assert timeline[0] == edit_lists(silent)[0]
    if cut == (32, 791) and video == "h264":
        assert len(timeline[0][1]) == 2
        assert "0:00.032 between edits" in log.stdout, log.stdout
        assert after[0][1][3]  # Second edit starts with a keyframe.
    elif cut == (32, 791):
        # AV1 stores the remaining 41 ticks of the first picture directly.
        assert timeline[0] == (0, [])
        assert "between edits" not in log.stdout
        end = Fraction(1001, 30000) - Fraction(32, 1000)
        assert after[0][0][:4] == (0, 0, end, True)
        assert after[0][1][0] == end
    checked = differences = 0
    for i in range(1, len(before)):
        if not cut:
            assert before[i] == after[i]
        else:
            assert after[i] and any(
                after[i] == before[i][j:j + len(after[i])] for j in range(len(before[i]))
            )
        warning = f"delayed sound: some players may trim the end of track {i} " in log.stdout
        # Only these cuts run out of trailing samples or hit the
        # privacy bound before the entire delay can be covered.
        short = source.name == "voices.mkv" and i == 2 and cut in ((10, 791), (22, 791), (0, 620))
        open_end = source.name == "talk.frag.mp4" and cut and cut[1] is None
        assert warning == bool(short or open_end), (i, warning, short, open_end)
        if source.name == "voices.mkv" and i == 2 and cut and cut[1] == 826:
            assert len(after[i]) == (9 if cut[0] == 107 else 10)
        count, different = check(source, movie, i, cut, single_edit(timeline[i]), warning)
        checked += count
        differences += different
    return checked, differences


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("rmedia", type=Path)
    parser.add_argument("--video", choices=("h264", "av1"), default="h264")
    args = parser.parse_args()
    movies = total = differences = 0
    for name in ("talk.mp4", "talk.frag.mp4", "talk.mkv", "talk.webm", "voices.mkv"):
        cuts = [None, (10, 791), (22, 791), (40, 791), (107, 791), (250, 750), (0, 620)]
        if name == "voices.mkv":
            cuts.extend([(32, 791), (107, 826), (187, 826)])
        if name == "talk.frag.mp4":
            cuts.extend([(22, None), (40, None)])
        for cut in cuts:
            with TemporaryDirectory() as folder:
                try:
                    n, player = test(args.rmedia.resolve(), Path(folder), CLIPS / name, cut, args.video)
                except Exception as error:
                    error.add_note(f"{name}, cut in milliseconds {cut}")
                    raise
                movies += 1
                total += n
                differences += player
    print(f"{movies} movies, {total} audio samples, {differences} reported playback differences")


if __name__ == "__main__":
    main()
