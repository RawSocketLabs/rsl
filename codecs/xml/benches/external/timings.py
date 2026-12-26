"""Raw worker protocol and distribution statistics. Never discard a slow call."""

from statistics import mean, median
from typing import NamedTuple


class Sample(NamedTuple):
    ns: int
    allocated_bytes: int | None = None
    gen0: int | None = None
    gen1: int | None = None
    gen2: int | None = None
    pause_ns: int | None = None


def read_warmups(output, requested):
    """Tiered .NET reports its actual warmup count before its timing records."""
    header, _, data = output.partition(b"\n")
    label, count = header.split()
    if label != b"warmups" or int(count) < requested:
        raise ValueError(f"invalid warmup record {header!r}")
    return int(count), data


def read_samples(output, count, managed):
    lines = output.splitlines()
    if len(lines) != count or count <= 0:
        raise ValueError(f"expected {count} samples, received {len(lines)}")
    result = []
    for line in lines:
        fields = [int(x) for x in line.split()]
        if len(fields) != (6 if managed else 1) or fields[0] <= 0 or min(fields) < 0:
            raise ValueError(f"invalid sample {line!r}")
        result.append(Sample(*fields))
    return result


def quantile(ordered, permille):
    """Nearest rank. Require at least five observations beyond that rank."""
    rank = (permille * len(ordered) + 999) // 1000
    return ordered[rank - 1] if len(ordered) - rank >= 5 else None


def quarter_medians(samples):
    """Show within-process drift even when every round has a similar median."""
    n = len(samples) // 4
    if n < 5:
        return None, None
    return median(s.ns for s in samples[:n]), median(s.ns for s in samples[-n:])


def delays(rounds, threshold, total_ns):
    """Full time spent in qualifying calls. A streak cannot cross a process restart."""
    count = duration = longest = 0
    for run in rounds:
        streak = 0
        for sample in run:
            if sample.ns < threshold:
                streak = 0
                continue
            count += 1
            duration += sample.ns
            streak += 1
            longest = max(longest, streak)
    return count, round(100 * duration / total_ns, 6), longest


def summarize(rounds):
    """Pool single-document times, preserving the location of the longest call."""
    if not rounds or not rounds[0] or any(len(r) != len(rounds[0]) for r in rounds):
        raise ValueError("missing or unequal process rounds")
    samples = [s for run in rounds for s in run]
    times = sorted(s.ns for s in samples)
    medians = [median(s.ns for s in run) for run in rounds]
    mid = median(times)
    total_ns = sum(times)
    doubled, doubled_share, doubled_streak = delays(rounds, 2 * mid, total_ns)
    late, late_share, late_streak = delays(rounds, mid + 1_000_000, total_ns)
    slowest = max(range(len(samples)), key=lambda i: samples[i].ns)
    run, index = divmod(slowest, len(rounds[0]))
    worst = samples[slowest]
    managed = worst.allocated_bytes is not None
    collections = [s for s in samples if s.gen0] if managed else []
    return {
        "n": len(times),
        "duration_ns": total_ns,
        "min_ns": times[0],
        "median_ns": mid,
        "mean_ns": round(mean(times), 2),
        "mad_ns": median(abs(t - mid) for t in times),
        "p90_ns": quantile(times, 900),
        "p95_ns": quantile(times, 950),
        "p99_ns": quantile(times, 990),
        "p999_ns": quantile(times, 999),
        "max_ns": worst.ns,
        "max_over_median": round(worst.ns / mid, 3),
        "ge_2x": doubled,
        "ge_2x_time_share_pct": doubled_share,
        "ge_2x_max_consecutive": doubled_streak,
        "ge_5x": sum(t >= 5 * mid for t in times),
        "ge_1ms_over_median": late,
        "ge_1ms_over_median_time_share_pct": late_share,
        "ge_1ms_over_median_max_consecutive": late_streak,
        "worst_round": run + 1,
        "worst_sample": index + 1,
        "run_median_min_ns": min(medians),
        "run_median_max_ns": max(medians),
        "median_allocated_bytes": median(s.allocated_bytes for s in samples) if managed else None,
        "gc_samples": len(collections) if managed else None,
        "gc_ge_2x": sum(s.ns >= 2 * mid for s in collections) if managed else None,
        "worst_sample_gc_pause_ns": worst.pause_ns,
    }
