"""Run isolated BTF differential checks and paired warm benchmarks on Linux."""

import argparse
from collections import defaultdict
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
from statistics import median, quantiles
from struct import pack
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
FIELDS = HERE / "fields.txt"
PEERS = ("rsl", "btf-rs", "libbpf")


def build(work, fetch):
    manifest = work / "Cargo.toml"
    manifest.write_text(f"""
[package]
name = "compare"
version = "0.0.0"
edition = "2024"
publish = false

[[bin]]
name = "compare"
path = {json.dumps(str(HERE / 'compare.rs'))}

[dependencies]
btf = {{ path = {json.dumps(str(HERE.parents[1]))} }}
btf-rs = "=2.0.1"
""")
    if fetch:
        subprocess.run(["cargo", "fetch", "--manifest-path", manifest], check=True)
    subprocess.run(["cargo", "build", "--release", "--offline", "--manifest-path", manifest,
                    "--target-dir", work / "target"], check=True)
    subprocess.run(["cc", "-O3", "-std=c11", "-Wall", "-Wextra", "-Werror",
                    HERE / "libbpf.c", "-l:libbpf.so.1", "-o", work / "libbpf"], check=True)
    rust = work / "target/release/compare"
    return {"rsl": rust, "btf-rs": rust, "libbpf": work / "libbpf"}


def compiler_inputs(work):
    for target in ("bpfel", "bpfeb"):
        obj = work / (target + ".o")
        data = work / (target + ".btf")
        subprocess.run(["clang", "-target", target, "-g", "-O2", "-c", "sample.c",
                        "-o", obj], cwd=HERE, check=True)
        subprocess.run(["llvm-objcopy", "--dump-section", f".BTF={data}", obj, os.devnull],
                       check=True)
        yield data


def synthetic_inputs(work):
    # Independently encode the 24-byte header and Linux 7.3 layout extension.
    def section(target, types, strings, extended=False):
        layout = b""
        if extended:
            layout = bytes.fromhex(
                "00000000 04000000 00000000 0c000000 000c0000 000c0000 00080000 00000000 "
                "00000000 00000000 00000000 00000000 00000000 00080000 04000000 000c0000 "
                "00000000 04000000 00000000 000c0000")
        header = pack("<HBB5I", 0xeb9f, 1, 0, 32 if extended else 24,
                      0, len(types), len(types) + len(layout), len(strings))
        if layout:
            header += pack("<2I", len(types), len(layout))
        target.write_bytes(header + types + layout + strings)
        return target

    legacy = pack("<10I", 1, 4 << 24 | 1, 8, 3, 2, 8, 5, 1 << 24, 4, 8 << 16 | 3)
    yield section(work / "legacy.btf", legacy, b"\0S\0f\0int\0"), None
    for count in (65535, 65536):
        names = bytearray(b"\0wide\0tail\0")
        types = bytearray(pack("<3I", 1, 6 << 24 | count, 4))
        for i in range(count):
            types.extend(pack("<II", len(names), i))
            names.extend(f"V_{i}\0".encode())
        types.extend(pack("<3I", 6, 4 << 24, 4))
        for header in (24, 32):
            path = work / f"enum-{count}-header-{header}.btf"
            yield section(path, types, names, header == 32), count


def check(peers, path, count=None):
    # IDs plus element ordinals make ordering within each declaration significant.
    # Readers can emit definitions in different orders.
    reference = None
    rejected = {}
    for peer, exe in peers.items():
        result = subprocess.run([exe, peer, "dump", path], capture_output=True)
        if result.returncode:
            diagnostic = result.stderr.decode().strip()
            if peer != "rsl" and count == 65536 and result.returncode == 2:
                # A peer with a 16-bit count can explicitly reject the wide control.
                # Crashes, partial output or disagreements never count as agreement.
                if not result.stdout:
                    rejected[peer] = diagnostic
                    continue
            raise ValueError(f"{path.name} {peer} failed ({result.returncode}) {diagnostic}")
        rows = sorted(result.stdout.splitlines())
        if reference is None:
            reference = rows
        elif rows != reference:
            for left, right in zip(reference, rows):
                if left != right:
                    raise ValueError(f"{path.name} rsl {left!r}, {peer} {right!r}")
            raise ValueError(f"{path.name} {peer} row count {len(rows)} != {len(reference)}")
    counts = {k: sum(row.startswith(k.encode() + b" ") for row in reference) for k in "AMEV"}
    counts["T"] = int(next(row for row in reference if row.startswith(b"T ")).split()[1])
    if count is not None:
        expected = [b"A 2 0 4 0 tail", f"E 1 0 4 {count} wide".encode(), b"T 2"]
        expected.extend(f"V 1 {i} {i} V_{i}".encode() for i in range(count))
        if reference != sorted(expected):
            raise ValueError(f"{path.name} expected values or following struct lost")
    status = f"rejected by {rejected}" if rejected else "all peers agree"
    print(path.name, status, counts, flush=True)
    return {"input": path.name, "sha256": sha256(path.read_bytes()).hexdigest(),
            "counts": counts, "rejected": rejected}


def measure(peers, path, samples, rounds, fields):
    rows = {p: defaultdict(list) for p in peers}
    expected = None
    for trial in range(rounds):
        start = trial % len(PEERS)
        for peer in PEERS[start:] + PEERS[:start]:
            args = [peers[peer], peer, "bench", path, fields, str(samples)]
            result = subprocess.check_output(args, text=True)
            answers = []
            for line in result.splitlines():
                key, value = line.split(" ", 1)
                if key == "field":
                    answers.append(value)
                else:
                    rows[peer][key].append(float(value))
            if sorted(v.split()[0] for v in answers) != sorted(fields.read_text().splitlines()):
                raise ValueError(f"{peer} incomplete field set")
            if expected is None:
                expected = answers
            elif answers != expected:
                raise ValueError(f"{peer} disagrees on individual byte offsets")
    for peer, series in rows.items():
        metrics = {"anon_kib", "parse", "drop", "hit", "miss", "duplicate",
                   "single", "resolved", "table"}
        if peer == "rsl":
            metrics.add("index_bytes")
        if set(series) != metrics:
            raise ValueError(f"{peer} unexpected measurements {list(series)}")
        for op, values in series.items():
            count = rounds if op in ("anon_kib", "index_bytes") else rounds * samples
            if len(values) != count:
                raise ValueError(f"{peer} {op} got {len(values)} samples, expected {count}")
            q1, _, q3 = quantiles(values, method="inclusive") if count > 1 else values * 3
            print(f"{peer:8s} {op:10s} {median(values):12.2f} [{q1:.2f}, {q3:.2f}]")
    print(path.name, len(expected), "offsets agree", flush=True)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kernels", nargs="*", type=Path, help="raw standalone kernel BTF")
    parser.add_argument("--cpu", type=int, help="pin timed processes to this logical CPU")
    parser.add_argument("--checks-only", action="store_true", help="skip all timing and field queries")
    parser.add_argument("--fetch", action="store_true", help="allow cargo fetch before offline build")
    parser.add_argument("--samples", type=int, default=11)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--fields", type=Path, default=FIELDS)
    parser.add_argument("--json", type=Path, help="write raw nanosecond samples and metadata")
    args = parser.parse_args()
    if args.rounds < 1 or args.samples < 1:
        parser.error("samples and rounds must be positive")
    output = {
        "host": platform.platform(),
        "cpu": args.cpu,
        "rustc": subprocess.check_output(["rustc", "--version"], text=True).strip(),
        "clang": subprocess.check_output(["clang", "--version"], text=True).splitlines()[0],
        "cc": subprocess.check_output(["cc", "--version"], text=True).splitlines()[0],
        "fields_sha256": sha256(args.fields.read_bytes()).hexdigest(),
        "samples": args.samples, "rounds": args.rounds, "inputs": [],
    }
    with tempfile.TemporaryDirectory(prefix="btf-compare-") as temp:
        work = Path(temp)
        peers = build(work, args.fetch)
        output["cargo_lock_sha256"] = sha256((work / "Cargo.lock").read_bytes()).hexdigest()
        output["libbpf"] = subprocess.check_output([peers["libbpf"], "--version"], text=True).strip()
        for path, count in synthetic_inputs(work):
            output["inputs"].append(check(peers, path, count))
        for path in compiler_inputs(work):
            output["inputs"].append(check(peers, path))
        if args.cpu is not None:
            os.sched_setaffinity(0, {args.cpu})
        for original in args.kernels:
            # All processes read one immutable snapshot, including for sysfs inputs.
            path = work / "kernel.btf"
            path.write_bytes(original.read_bytes())
            info = check(peers, path)
            info["input"] = original.name
            print(original.name, info["sha256"], flush=True)
            if not args.checks_only:
                info["measurements"] = measure(peers, path, args.samples, args.rounds, args.fields)
            output["inputs"].append(info)
    if args.json:
        args.json.write_text(json.dumps(output, indent=2) + "\n")


if __name__ == "__main__":
    main()
