#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Check transport programs, AVC remuxing and extracted bytes against FFmpeg.

Generate local recordings from the small checked-in test clips. Each run
owns a temporary directory. No downloaded streams or reference files.
"""

import argparse
from collections import Counter, defaultdict
from fractions import Fraction
import hashlib
from itertools import chain
import json
from pathlib import Path
import subprocess
import tempfile

CLIPS = Path(__file__).resolve().parents[1] / "media/tests/clips"
CODECS = {
    "h264": "H.264",
    "hevc": "H.265",
    "mpeg2video": "MPEG-2 video",
    "mp2": "MPEG audio",
    "mp3": "MPEG audio",
    "aac": "AAC",
    "aac_latm": "other",
}


def checked(body):
    """Add section length and CRC-32/MPEG-2 without a lookup table."""
    body[1:3] = (0xB000 + len(body) + 1).to_bytes(2, "big")
    crc = 0xFFFFFFFF
    for byte in body:
        crc ^= byte << 24
        for _ in range(8):
            crc = ((crc << 1) ^ (0x04C11DB7 if crc >> 31 else 0)) & 0xFFFFFFFF
    return body + crc.to_bytes(4, "big")


def expand(data, sections, per_section, shared=False):
    """Replace just the tables of the single-program clip, keeping both PIDs."""
    counters = Counter()

    def map_pid(number):
        return 4096 if shared else 4095 + number

    def carry(pid, body):
        payload = b"\0" + checked(body)
        for start in range(0, len(payload), 184):
            flags = pid | (0x4000 if start == 0 else 0)
            header = b"\x47" + flags.to_bytes(2, "big") + bytes([0x10 | (counters[pid] & 15)])
            yield header + payload[start : start + 184].ljust(184, b"\xff")
            counters[pid] += 1

    for start in range(0, len(data), 188):
        packet = data[start : start + 188]
        pid = int.from_bytes(packet[1:3], "big") & 8191
        if pid not in (0, 4096):
            yield packet
            continue

        # The original PAT and PMT each fit after a zero pointer, no adaptation.
        assert packet[1] & 0x40 and packet[3] & 0x30 == 0x10 and packet[4] == 0
        end = 8 + (int.from_bytes(packet[6:8], "big") & 4095)
        assert end <= len(packet)
        if pid == 0:
            for index in range(sections):
                body = bytearray(packet[5:11]) + bytes([index, sections - 1])
                for entry in range(per_section):
                    number = index * per_section + entry + 1
                    body.extend(number.to_bytes(2, "big"))
                    body.extend((0xE000 | map_pid(number)).to_bytes(2, "big"))
                yield from carry(0, body)
        else:
            for number in range(1, sections * per_section + 1):
                body = bytearray(packet[5 : end - 4])
                body[3:5] = number.to_bytes(2, "big")
                if shared:
                    body[5] = 0xC1 | (number << 1)
                yield from carry(map_pid(number), body)


def recordings(folder):
    cases = {
        "one": "-map 0",
        "picture": "-map 0:v",
        "sound": "-map 0:a",
        "constant": "-map 0 -muxrate 600000 -pcr_period 20",
        "version31": (
            "-map 0 -mpegts_service_id 65535 -mpegts_transport_stream_id 43210 "
            "-mpegts_pmt_start_pid 8000 -mpegts_start_pid 1234 -tables_version 31"
        ),
        "start": "-map 0 -mpegts_flags +initial_discontinuity+resend_headers",
        "two": (
            "-map 0 -map 0:a -program program_num=66:st=0:st=1 -program program_num=18:st=2 "
            "-streamid 0:601 -streamid 1:318 -streamid 2:521"
        ),
        "shared": "-map 0 -map 0:a -program program_num=4:st=0:st=1 -program program_num=5:st=0:st=2",
        "many": "-map 0:v" + " -map 0:a" * 25,
        "wrap": "-map 0 -output_ts_offset 95442",
        "latm": "-map 0:a -mpegts_flags +latm",
        "hevc": "-map 0:v",
        "mp3": "-map 0:a",
        "mpeg2": "-map 0 -c:v mpeg2video -c:a mp2 -pix_fmt yuv420p",
    }
    for name, options in cases.items():
        clip = {"hevc": "turn.mp4", "mp3": "tone.mp3.mp4"}.get(name, "talk.mp4")
        path = folder / f"{name}.ts"
        codec = [] if name == "mpeg2" else ["-c", "copy"]
        # Remove a different packet from each extra copy so selecting the
        # wrong PID cannot accidentally produce the right elementary stream.
        audio = {"two": 2, "shared": 2, "many": 25}.get(name, 1)
        for i in range(1, audio):
            codec.extend([f"-bsf:a:{i}", f"noise=drop=not(n-{i})"])
        subprocess.run(
            ["ffmpeg", "-v", "error", "-nostdin", "-i", CLIPS / clip, *options.split(),
             *codec, "-f", "mpegts", path],
            check=True,
        )
        yield path

    data = (folder / "one.ts").read_bytes()
    for name, args in [("large", (1, 65)), ("split", (3, 3)), ("common", (1, 4, True))]:
        path = folder / f"{name}.ts"
        path.write_bytes(b"".join(expand(data, *args)))
        yield path


def directory(tool, path, counts):
    actual = json.loads(subprocess.check_output([tool, "inspect", path, "--json"]))
    pipe = json.loads(subprocess.check_output([tool, "inspect", "-", "--json"], input=path.read_bytes()))
    assert actual.pop("path") == str(path) and pipe.pop("path") is None
    assert pipe == actual and not actual["notes"] and actual["length"] is None

    # Reading to EOF with -show_packets can change ffprobe's program membership
    # on multi-section PATs. Get the opening snapshot on a separate pass.
    probe = json.loads(subprocess.check_output(["ffprobe", "-v", "error", "-of", "json", "-show_programs", path]))
    transport = actual["transport"]
    special = path.stem == "version31"
    assert transport["transport_stream_id"] == (43210 if special else 1)
    assert transport["version"] == (31 if special else 0)
    tracks = {}
    for program, ref in zip(transport["programs"], probe["programs"], strict=True):
        assert program["number"] == ref["program_num"]
        assert program["map_pid"] == ref["pmt_pid"] and program["pcr_pid"] == ref["pcr_pid"]
        version = ref["program_num"] if path.stem == "common" else transport["version"]
        assert program["version"] == version
        for entry, stream in zip(program["streams"], ref["streams"], strict=True):
            pid = int(stream["id"], 16)
            track, index = tracks.setdefault(pid, (len(tracks), stream["index"]))
            assert index == stream["index"]
            codec = stream["codec_name"]
            # FFmpeg reports the registration code HEVC in place of stream_type.
            tag = 0x24 if codec == "hevc" else int(stream["codec_tag"], 16)
            assert entry == {"pid": pid, "track": track, "stream_type": tag}, (path.name, entry)
            description = actual["tracks"][track]
            assert description["index"] == track and description["kind"] == stream["codec_type"]
            language = stream.get("tags", {}).get("language")
            assert description["language"] == (None if language == "und" else language)
            assert description["setups"][0]["codec"] == CODECS[codec]
            counts["entries"] += 1
        counts["programs"] += 1
    assert tracks and len(tracks) == len(actual["tracks"])
    return tracks


def check(tool, path, counts):
    tracks = directory(tool, path, counts)
    packets = defaultdict(list)
    probe = subprocess.check_output(
        ["ffprobe", "-v", "error", "-of", "json", "-show_packets", "-show_data_hash", "sha256", path]
    )
    for packet in json.loads(probe)["packets"]:
        packets[packet["stream_index"]].append(packet)
    assert set(packets) == {index for _, index in tracks.values()}
    distinct = {tuple(p["data_hash"] for p in stream) for stream in packets.values()}
    assert len(distinct) == len(tracks), "distinct PIDs need distinct payloads"
    for pid, (track, index) in tracks.items():
        target = path.with_suffix(f".{track}.es")
        options = ["--track", str(track), "--elementary"]
        command = [tool, "extract", path, target, *options]
        plan = subprocess.check_output([*command, "--plan"])
        assert not target.exists()
        report = subprocess.check_output(command)
        data = target.read_bytes()
        assert plan == report
        assert f"copies track {track} (PID {pid}) from ".encode() in report.splitlines()[1]
        assert report.splitlines()[0].endswith(f"  {len(data)} bytes".encode())
        again = subprocess.run(command, capture_output=True)
        assert again.returncode == 1 and data == target.read_bytes()
        piped = subprocess.run(
            [tool, "extract", "-", "-", *options], input=path.read_bytes(), capture_output=True, check=True
        )
        assert piped.stdout == data

        # One PES can carry several frames. Compare at ffprobe's boundaries,
        # including ADTS/LATM framing and every Annex B start code.
        offset = 0
        for packet in packets[index]:
            end = offset + int(packet["size"])
            digest = hashlib.sha256(data[offset:end]).hexdigest()
            assert "SHA256:" + digest == packet["data_hash"], (path.name, pid, offset)
            offset = end
            counts["packets"] += 1
        assert offset == len(data) > 0, (path.name, pid, offset, len(data))
        counts["tracks"] += 1
        counts["bytes"] += offset
    counts["recordings"] += 1


def pictures(path):
    """Use one time base, frame and packet sequence for each input or output."""
    transport = path.suffix == ".ts"
    options = [] if transport else ["-ignore_editlist", "1"]
    probe = json.loads(subprocess.check_output(
        ["ffprobe", "-v", "error", *options, "-select_streams", "v:0", "-of", "json",
         "-show_packets", "-show_entries", "stream=time_base,codec_name:packet=pts,dts,flags,size", path]
    ))
    stream, = probe["streams"]
    assert stream["codec_name"] == "h264"
    scale = Fraction(stream["time_base"]) * 90_000
    packets = probe["packets"]
    origin = 18_000 if transport else packets[0]["dts"]
    if transport:
        assert scale == 1 and packets[0]["dts"] == origin
    data = subprocess.check_output(
        ["ffmpeg", "-nostdin", "-v", "error", "-xerror", *options, "-i", path,
         "-map", "0:v:0", "-c", "copy", "-f", "data", "-"]
    )
    offset = 0
    for packet in packets:
        end = offset + int(packet["size"])
        picture = data[offset:end]
        offset = end
        key = "K" in packet["flags"]
        if transport:
            empty, aud, *units = picture.split(b"\0\0\0\1")
            assert not empty and len(aud) == 2 and aud[0] == 9
            if key:
                assert [unit[0] & 31 for unit in units[:2]] == [7, 8]
                units = units[2:]
        else:
            # All four source fixtures store four-byte NAL lengths.
            units = []
            while picture:
                size = int.from_bytes(picture[:4], "big")
                assert 0 < size <= len(picture) - 4
                units.append(picture[4:4 + size])
                picture = picture[4 + size:]
        assert units and key == any(unit[0] & 31 == 5 for unit in units)
        yield (packet["pts"] - origin) * scale, (packet["dts"] - origin) * scale, key, units
    assert offset == len(data)


def pixels(path):
    return subprocess.check_output(
        ["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-i", path, "-map", "0:v:0",
         "-fps_mode", "passthrough", "-f", "rawvideo", "-"]
    )


def exports(tool, folder, counts):
    """Check remuxing, then feed each result through the recording checks."""
    encoded = folder / "native.mp4"
    subprocess.check_output(
        [tool, "convert", CLIPS / "talk.mp4", encoded, "--video-only", "h264", "--key-interval", "7"]
    )
    for source in [CLIPS / "talk.mp4", CLIPS / "talk.frag.mp4", CLIPS / "x264.mp4", encoded]:
        path = folder / f"out-{source.stem}.ts"
        command = [tool, "extract", source, path, "--video"]
        plan = subprocess.check_output([*command, "--plan"])
        assert not path.exists()
        assert subprocess.check_output(command) == plan
        pipe = subprocess.run(
            [tool, "extract", "-", "-", "--video", "--as", "ts"],
            input=source.read_bytes(), capture_output=True, check=True,
        )
        assert pipe.stdout == path.read_bytes()
        expected, actual = pictures(source), pictures(path)
        for index, (left, right) in enumerate(zip(expected, actual, strict=True)):
            assert left == right, (source.name, index, left[:3], right[:3])
            counts["exported pictures"] += 1
        assert pixels(path) == pixels(source), source.name
        yield path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rmedia", type=Path)
    tool = parser.parse_args().rmedia.resolve(strict=True)
    if not __debug__:
        parser.error("run without -O so comparisons are enabled")
    counts = Counter()
    with tempfile.TemporaryDirectory(prefix="tscheck-") as folder:
        for path in chain(recordings(Path(folder)), exports(tool, Path(folder), counts)):
            try:
                check(tool, path, counts)
            except Exception as problem:
                problem.add_note(f"Checking {path.name}")
                raise
    print("Matched " + ", ".join(f"{value} {name}" for name, value in sorted(counts.items())))


if __name__ == "__main__":
    main()
