#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["av", "numpy"]
# ///
"""Play generated HLS over HTTP byte ranges and compare with the media file.

Use only the repository's tiny test clips. An ephemeral loopback server
exposes two fixed resources in memory. No files are served by pathname.
"""

import argparse
import io
import os
from pathlib import Path
import re
import subprocess
import tempfile

from playback import decode, serve


CLIPS = Path(__file__).resolve().parents[1] / "media/tests/clips"


def playlist_server(playlist, movie, video, transport):
    media = "/media.ts" if transport else "/media.mp4"
    mime = "video/mp2t" if transport else ("video/mp4" if video else "audio/mp4")
    resources = {
        "/index.m3u8": (playlist, "application/vnd.apple.mpegurl"),
        media: (movie, mime),
    }
    return serve(resources, "/index.m3u8", media)


def pieces(playlist, movie, transport):
    ranges = re.findall(rb"(\d+)@(\d+)", playlist)
    count = playlist.count(b"#EXTINF:")
    assert count and len(ranges) == count + (not transport)
    if transport:
        assert b"#EXT-X-VERSION:4\n" in playlist and b"#EXT-X-MAP:" not in playlist
        assert playlist.splitlines().count(b"media.ts") == count
        yield b""  # PAT and PMT are in each range.
    assert playlist.endswith(b"#EXT-X-ENDLIST\n")
    at = 0
    for size, offset in ranges:
        assert int(offset) == at and int(size) > 0
        end = at + int(size)
        if transport:
            assert int(size) % 188 == 0 and int(size) >= 3 * 188
            assert movie[at:at+3] == b"\x47\x40\x00"
            assert movie[at+188:at+191] == b"\x47\x50\x00"
        else:
            assert movie[at+4:at+8] == (b"ftyp" if not at else b"moof")
        yield movie[at:end]
        at = end
    assert at == len(movie)


def covered(requests, size):
    """Players may coalesce neighboring requests or repeat initialization."""
    through = 0
    for first, end in sorted(requests):
        assert first <= through, (requests, through)
        through = max(through, end)
    assert through == size, (requests, size)


def gstreamer(url, pictures, audio):
    # Require decoded output on every expected sink. A playbin can reach
    # EOS successfully even if a required decoder is missing.
    play = subprocess.run(
        [
            "gst-launch-1.0", "-v", "playbin3", f"uri={url}",
            "video-sink=fakesink name=video sync=false silent=false",
            "audio-sink=fakesink name=audio sync=false silent=false",
        ],
        timeout=30, capture_output=True, text=True, env={**os.environ, "LC_ALL": "C"},
    )
    assert play.returncode == 0, play.stderr
    for name, expected in [("video", pictures), ("audio", audio)]:
        if expected:
            assert f"GstFakeSink:{name}: last-message = chain" in play.stdout, (
                name, play.stderr, play.stdout[-300:]
            )


def check(output, use_gst, kinds, source, transport):
    playlist = (output / "index.m3u8").read_bytes()
    movie = (output / ("media.ts" if transport else "media.mp4")).read_bytes()
    init, *segments = pieces(playlist, movie, transport)
    expected = decode(io.BytesIO(movie))
    pictures, audio, samples, packets = expected
    assert packets.keys() == kinds, ("tracks", packets.keys(), kinds)
    assert bool(pictures) == ("video" in kinds), "unexpected or missing video"
    assert bool(audio) == ("audio" in kinds) and bool(samples) == bool(audio), (
        "unexpected or missing audio"
    )
    if transport:
        original, *_ = decode(str(source), pictures_only=True)
        assert pictures == original, "transport pictures differ from the input"
    if pictures:
        # Fresh decoders at every boundary. This is specific to the
        # closed GOPs in these fixtures, not a general independence claim.
        separate = []
        for piece in segments:
            frames, *_ = decode(io.BytesIO(init + piece), pictures_only=True)
            separate.extend(frames)
        assert pictures == separate, "video differs when starting at a segment"

    with playlist_server(playlist, movie, bool(pictures), transport) as (url, requests):
        got = decode(url)
        assert expected[:3] == got[:3], "playlist playback differs from the media file"
        # Audio and video can be interleaved differently. Compare in
        # decode order per track and count one-sided duration guesses.
        assert packets.keys() == got[3].keys()
        missing = 0
        for kind, stream in packets.items():
            for left, right in zip(stream, got[3][kind], strict=True):
                if transport:
                    assert left[0] is not None and left[1] is not None, "missing transport PTS or DTS"
                assert left[:3] == right[:3], "PTS, DTS or packet bytes differ"
                if left[3] and right[3]:
                    assert left[3] == right[3], (left[3], right[3])
                elif left[3] != right[3]:
                    missing += 1
        covered(requests, len(movie))
        if use_gst:
            requests.clear()
            gstreamer(url, "video" in kinds, "audio" in kinds)
            covered(requests, len(movie))
    return len(segments), len(pictures), samples, sum(map(len, packets.values())), missing


def mp4_cases():
    both = {"video", "audio"}
    for name in ["talk.mp4", "talk.frag.mp4", "talk.mkv", "talk.webm"]:
        yield name, ["--segment-duration", "0"], both
    for name in ["av1.webm", "x264.mp4", "turn.mp4"]:
        yield name, ["--segment-duration", "0"], {"video"}
    yield "tone.mp3.mp4", ["--segment-duration", "0"], {"audio"}
    for sound in ["1", "2"]:
        yield "voices.mkv", ["--track", "0", "--track", sound], both
    for name in ["talk.mp4", "talk.mkv"]:
        yield name, ["--audio", "--segment-duration", "0.5"], {"audio"}
        yield name, ["--video", "--segment-duration", "0.7"], {"video"}
        yield name, ["--from", "0.7", "--to", "1.7", "--segment-duration", "0"], both


def cases(native):
    for name, args, kinds in mp4_cases():
        yield CLIPS / name, args, kinds, None
    for source, count in [
        (CLIPS / "talk.mp4", 4), (CLIPS / "talk.frag.mp4", 4),
        (CLIPS / "x264.mp4", 2), (native, 9),
    ]:
        yield source, ["--mpeg-ts", "--video", "--segment-duration", "0"], {"video"}, count
    yield CLIPS / "talk.mp4", ["--mpeg-ts", "--track", "0", "--segment-duration", "1.002"], {"video"}, 2


def main():
    if not __debug__:
        raise SystemExit("HLS checks require assertions. Run without -O or PYTHONOPTIMIZE.")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rmedia", type=Path)
    parser.add_argument("--gstreamer", action="store_true",
                        help="also require GStreamer playbin3 output on all clips except HEVC")
    options = parser.parse_args()
    os.environ["NO_PROXY"] = os.environ["no_proxy"] = "127.0.0.1"
    segments = pictures = samples = played = packets = missing = 0
    with tempfile.TemporaryDirectory() as folder:
        native = Path(folder).resolve() / "native.mp4"
        subprocess.run(
            [options.rmedia.resolve(), "convert", CLIPS / "talk.mp4", native,
             "--video-only", "h264", "--key-interval", "7"],
            stdout=subprocess.DEVNULL, check=True, timeout=30,
        )
        for count, (source, args, kinds, expected) in enumerate(cases(native), 1):
            output = Path(folder) / str(count)
            command = [options.rmedia.resolve(), "hls", source, output, *args]
            subprocess.run(command, stdout=subprocess.DEVNULL, check=True, timeout=30)
            use_gst = options.gstreamer and source.name != "turn.mp4"
            print(source.name, *args, flush=True)
            parts, frames, sound, encoded, gaps = check(
                output, use_gst, kinds, source, "--mpeg-ts" in args
            )
            if expected is not None:
                assert parts == expected, (source.name, args, parts)
            packets += encoded
            missing += gaps
            segments += parts
            pictures += frames
            samples += sound
            played += use_gst
    print(f"PyAV played {count} presentations with {segments} segments, "
          f"{pictures} pictures and {samples} audio samples per channel")
    print(f"Matched {packets} packets including PTS and DTS, "
          f"{missing} durations reported by just one demuxer")
    if options.gstreamer:
        print(f"GStreamer played {played} presentations (HEVC excluded)")


if __name__ == "__main__":
    main()
