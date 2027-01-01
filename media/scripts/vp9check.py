#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.10"
# dependencies = []
# ///
"""Compare VP9 frame descriptions with FFmpeg's trace_headers, including hidden frames.

    cargo build -p media-vp9 --example headers
    uv run --offline media/scripts/vp9check.py target/debug/examples/headers --generate [FILE ...]

Each file can be a VP9 IVF stream or a video file such as WebM. For example, pass the numbered
vp9?-2-??-*.{webm,ivf} files from WebM's libvpx test data. All conversions are stream copies.
With --generate, also make small test patterns using libvpx-vp9 in a temporary directory.
"""

import argparse
import concurrent.futures
import re
import subprocess
import sys
import tempfile
from pathlib import Path

FFMPEG = ["ffmpeg", "-nostdin", "-hide_banner", "-loglevel", "error"]
LAYOUTS = {(0, 1): "Yuv440", (1, 0): "Yuv422", (0, 0): "Yuv444", (1, 1): "Yuv420"}


def generate(root):
    """Profiles 0 to 3, odd edges, tile grids, lossless, segmentation and alternate references."""
    cases = [
        ("73x41", 5, ["-frame-parallel", "0"]),
        ("513x129", 3, ["-tile-columns", "1", "-tile-rows", "1"]),
        ("64x64", 7, ["-lossless", "1", "-crf", "0"]),
        ("303x67", 2, ["-error-resilient", "1"]),
        ("128x128", 25, ["-lag-in-frames", "16", "-auto-alt-ref", "1", "-frame-parallel", "0"]),
        ("64x192", 6, ["-tile-rows", "2", "-aq-mode", "1"]),
    ]
    for family in ["yuv420p", "yuv422p", "yuv440p", "yuv444p", "gbrp"]:
        for depth in ["", "10le", "12le"]:
            fmt = family + depth
            for i, (size, count, options) in enumerate(cases):
                dest = root / f"{i}-{fmt}.ivf"
                args = [*FFMPEG, "-filter_threads", "1", "-f", "lavfi", "-i", f"testsrc=size={size}:rate=10,format={fmt}",
                        "-frames:v", str(count), "-an", "-pix_fmt", fmt, "-c:v", "libvpx-vp9", "-threads", "1",
                        "-b:v", "0", "-crf", "30", "-speed", "4", *options, dest]
                yield dest, [args]
    for fmt in ["yuv420p", "yuv444p", "yuv420p10le", "yuv422p12le"]:
        dest = root / f"hidden-{fmt}.ivf"
        args = [*FFMPEG, "-filter_threads", "1", "-f", "lavfi", "-i", f"testsrc2=s=192x104:r=15,format={fmt}",
                "-frames:v", "48", "-an", "-threads", "1", "-pix_fmt", fmt, "-c:v", "libvpx-vp9", "-g", "48",
                "-speed", "2", "-b:v", "100k", "-lag-in-frames", "25", "-auto-alt-ref", "1", "-frame-parallel", "0",
                "-passlogfile", root / f"pass-{fmt}"]
        yield dest, [[*args, "-pass", "1", "-f", "null", "-"], [*args, "-pass", "2", dest]]


def trace(path):
    args = [*FFMPEG, "-loglevel", "info", "-i", path, "-map", "0:v:0", "-c", "copy", "-copyinkf",
            "-bsf:v", "trace_headers", "-f", "null", "-"]
    log = subprocess.run(args, text=True, stderr=subprocess.PIPE, check=True).stderr
    frames = []
    for line in re.findall(r"^\[trace_headers @ [^\]]+\] (.*)$", log, re.M):
        if line == "Frame":
            frames.append({})
        elif frames and (match := re.match(r"\d+\s+([\w.\[\]]+)\s+[01]*\s*=\s*(-?\d+)", line)):
            frames[-1][match[1]] = int(match[2])
    return frames


def expected(frames):
    slots = [None] * 8
    for t in frames:
        if "frame_to_show_map_idx" in t:
            index = t["frame_to_show_map_idx"]
            yield dict(slots[index], again=index, shown=1)
            continue
        profile = t["profile_low_bit"] + 2 * t["profile_high_bit"]
        if not t["frame_type"] or t.get("intra_only"):
            color = t.get("color_space", 1)
            bits = 10 + 2 * t["ten_or_twelve_bit"] if profile >= 2 else 8
            layout = "Yuv444" if color == 7 else LAYOUTS[t.get("subsampling_x", 1), t.get("subsampling_y", 1)]
        if "frame_width_minus_1" in t:
            size = f"{1 + t['frame_width_minus_1']}x{1 + t['frame_height_minus_1']}"
        else:
            i = next(i for i in range(3) if t.get(f"found_ref[{i}]"))
            size = slots[t[f"ref_frame_idx[{i}]"]]["size"]
        render = size
        if t["render_and_frame_size_different"]:
            render = f"{1 + t['render_width_minus_1']}x{1 + t['render_height_minus_1']}"
        image = dict(profile=profile, color=color, bits=bits, layout=layout, size=size, render=render)
        refresh = t.get("refresh_frame_flags", 255)
        for i in range(8):
            if refresh & (1 << i):
                slots[i] = image
        yield dict(image, shown=t["show_frame"], key=1 - t["frame_type"], resilient=t["error_resilient_mode"],
                   refresh=refresh, context=t["frame_context_idx"], save=t.get("refresh_frame_context", 0),
                   adaptive=1 - t.get("frame_parallel_decoding_mode", 1), filter=t["loop_filter_level"],
                   sharp=t["loop_filter_sharpness"], quantizer=t["base_q_idx"], segments=t["segmentation_enabled"],
                   tiles=f"{1 << t['tile_cols_log2']}x{1 << t['tile_rows_log2']}", compressed=t["header_size_in_bytes"])


def check(program, task):
    path, commands = task
    try:
        for cmd in commands:
            subprocess.run(cmd, check=True)
        with tempfile.TemporaryDirectory() as work:
            stream = path
            if path.suffix != ".ivf":
                stream = Path(work) / "input.ivf"
                subprocess.run([*FFMPEG, "-i", path, "-map", "0:v:0", "-c", "copy", "-copyinkf", stream], check=True)
            lines = subprocess.check_output([program, stream], text=True).splitlines()
            reference = trace(stream)
        if not reference or len(lines) != len(reference):
            raise ValueError(f"{len(lines)} frame(s), trace has {len(reference)}")
        for i, (line, want) in enumerate(zip(lines, expected(reference), strict=True)):
            actual = dict(word.split("=", 1) for word in line.split())
            for key, value in want.items():
                if actual.get(key) != str(value):
                    raise ValueError(f"frame {i} {key} is {actual.get(key)}, expected {value}")
        return len(lines)
    except (OSError, subprocess.CalledProcessError, ValueError, KeyError) as e:
        print(f"{path}: {e}", file=sys.stderr)
        return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("program", type=Path)
    parser.add_argument("files", nargs="*", type=Path)
    parser.add_argument("--generate", action="store_true")
    parser.add_argument("--jobs", type=int, default=4)
    args = parser.parse_intermixed_args()
    if args.jobs < 1 or not (args.files or args.generate):
        parser.error("specify a file or --generate and a positive number of jobs")
    with tempfile.TemporaryDirectory() as work, concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        tasks = [(path.resolve(), []) for path in args.files]
        if args.generate:
            tasks.extend(generate(Path(work)))
        counts = list(pool.map(lambda task: check(args.program.resolve(), task), tasks))
    print(f"{len(tasks) - counts.count(0)}/{len(tasks)} streams, {sum(counts)} frames matched")
    return int(0 in counts)


if __name__ == "__main__":
    sys.exit(main())
