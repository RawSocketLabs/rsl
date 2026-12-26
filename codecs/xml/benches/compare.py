"""Compare two locally built XML benchmark binaries using interleaved runs."""

import argparse
import re
import statistics
import subprocess
import sys
from pathlib import Path


def grouped_rows(lines):
    """Qualify cross_library and async_io cases by the number of records."""
    groups = set()
    count = None
    empty = False
    for line in lines:
        header = re.fullmatch(r"rows=([0-9]+) bytes=([0-9]+) median_ns \[min,max\]", line)
        if header:
            count, size = map(int, header.groups())
            if empty or not count or not size or count in groups:
                raise ValueError(f"empty or invalid benchmark group: {line}")
            groups.add(count)
            empty = True
            continue
        row = re.fullmatch(r"(\S+) ([0-9]+) \[([0-9]+),([0-9]+)\]", line)
        if count is None or not row:
            raise ValueError(f"invalid grouped benchmark row: {line}")
        case, middle, low, high = row.groups()
        yield f"{case}@{count}", size, middle, low, high
        empty = False
    if empty:
        raise ValueError(f"missing results for {count} records")


def read_results(output):
    """Reject truncated rows, duplicate cases and nonsensical summaries."""
    lines = output.splitlines()
    if len(lines) < 2:
        raise ValueError("expected a release-mode XML benchmark with at least one case")
    if lines[0].split() == "case bytes median_ns min_ns max_ns".split():
        entries = (line.split() for line in lines[1:])
    else:
        entries = grouped_rows(lines)
    rows = {}
    for case, size, middle, low, high in entries:
        size, middle, low, high = map(int, (size, middle, low, high))
        if case in rows or size < 0 or not 0 < low <= middle <= high:
            raise ValueError(f"invalid or duplicate benchmark case: {case}")
        rows[case] = (size, middle)
    return rows


def compare(binaries, flags, pairs):
    samples = [{}, {}]
    sizes = None
    for pair in range(pairs):
        for side in (0, 1) if pair % 2 == 0 else (1, 0):
            output = subprocess.check_output([binaries[side], *flags], text=True)
            rows = read_results(output)
            current = {case: size for case, (size, _) in rows.items()}
            if sizes is None:
                sizes = current
            if sizes != current:
                changed = sorted(k for k in sizes.keys() | current.keys()
                                 if sizes.get(k) != current.get(k))
                raise ValueError(f"case set or wire size changed: {changed}")
            for case, (_, ns) in rows.items():
                samples[side].setdefault(case, []).append(ns)
    print("case bytes before_ns after_ns change_pct faster_pairs total_pairs")
    for case, size in sizes.items():
        a, b = (side[case] for side in samples)
        before, after = statistics.median(a), statistics.median(b)
        faster = sum(y < x for x, y in zip(a, b))
        print(case, size, before, after, f"{100 * (after / before - 1):+.1f}", faster, pairs)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--pairs", type=int, default=5)
    scope = parser.add_mutually_exclusive_group()
    scope.add_argument("--record-encode-only", action="store_true")
    scope.add_argument("--records-only", action="store_true")
    scope.add_argument("--service-only", action="store_true")
    scope.add_argument("--xsi-only", action="store_true")
    scope.add_argument("--replay-only", action="store_true")
    scope.add_argument("--dispatch-only", action="store_true")
    scope.add_argument("--scanner-only", action="store_true")
    scope.add_argument("--receive-only", action="store_true")
    scope.add_argument("--strings-only", action="store_true")
    scope.add_argument("--scalars-only", action="store_true")
    scope.add_argument("--bulk-only", action="store_true")
    scope.add_argument("--fields-only", action="store_true")
    args = parser.parse_args()
    if args.pairs < 1:
        parser.error("--pairs must be positive")
    flags = []
    if args.record_encode_only:
        flags.append("--record-encode-only")
    if args.records_only:
        flags.append("--records-only")
    if args.replay_only:
        flags.append("--replay-only")
    if args.dispatch_only:
        flags.append("--dispatch-only")
    if args.scanner_only:
        flags.append("--scanner-only")
    if args.receive_only:
        flags.append("--receive-only")
    if args.strings_only:
        flags.append("--strings-only")
    if args.scalars_only:
        flags.append("--scalars-only")
    if args.bulk_only:
        flags.append("--bulk-only")
    if args.fields_only:
        flags.append("--fields-only")
    if args.service_only:
        flags.append("--service-only")
    if args.xsi_only:
        flags.append("--xsi-only")
    try:
        compare([args.before.resolve(), args.after.resolve()], flags, args.pairs)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))


if __name__ == "__main__":
    main()
