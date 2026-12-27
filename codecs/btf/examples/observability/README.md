# Replaying Linux statistics with typed BTF fields

The [example](main.rs) resolves three [application layouts](layout.rs) once,
drops the BTF and its indexes, then reads twelve values per sample.

| Native source | Values in output order |
| --- | --- |
| `sysinfo` | Uptime in seconds, process count, free RAM units, bytes per unit |
| `getrusage(RUSAGE_SELF)` | System CPU seconds and remaining microseconds, peak RSS in KiB, minor faults |
| `getsockopt(TCP_INFO)` | State, smoothed RTT in µs, congestion window in segments, bytes acknowledged |

Use a native 64-bit Linux host with matching BTF, a C compiler, recent Linux
headers and loopback enabled. The [collector](sample.c) opens a TCP connection
to itself on `127.0.0.1`, exchanges one byte in each direction per sample and
saves just the bytes returned by the OS. It prints the expected values from
the same C objects, so a changing counter cannot skew the comparison.
No privileged access, kernel memory reads or BPF programs are involved.

Run from the workspace root with trusted local inputs. Each invocation of
the collector needs an empty working directory.

```bash
set -euo pipefail
work=$(mktemp -d "${TMPDIR:-/tmp}/btf-observe.XXXXXXXX")
cc -std=c11 -O2 -Wall -Wextra -Werror \
    codecs/btf/examples/observability/sample.c -o "$work/collect"
(cd "$work" && ./collect > expected)
cargo run --locked --release -p btf --example observability -- \
    /sys/kernel/btf/vmlinux "$work"/sample-* > "$work/actual"
diff -u "$work/expected" "$work/actual"
```

The example assumes native `long` and time fields are 64 bits. A process
using a compatibility ABI needs its own matching layout. A short TCP result
fails if it ends before `tcpi_bytes_acked`. Padding after the last requested
field is optional. A layout cannot detect a different ABI in a byte slice.

## Timing the in-memory work

In the same shell, choose an available CPU (here 5). This builds the
[standalone benchmark](../../benches/observability/measure.rs) using the
library and the example's actual layout code. Python 3 reads the Cargo
target path and computes the median and inclusive quartiles.

```bash
set -euo pipefail
cargo build --locked -p btf --release
target=$(cargo metadata --format-version 1 --no-deps --offline |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
rustc --edition=2024 -O -D warnings --extern btf="$target/release/libbtf.rlib" \
    codecs/btf/benches/observability/measure.rs -o "$work/measure"
taskset -c 5 "$work/measure" /sys/kernel/btf/vmlinux "$work"/sample-* > "$work/ns"
python3 - "$work/ns" <<'PY'
from collections import defaultdict
from statistics import quantiles
import sys

values = defaultdict(list)
with open(sys.argv[1]) as rows:
    for row in rows:
        name, value = row.split()
        values[name].append(float(value))
for name, group in values.items():
    if name.endswith("_bytes"):
        print(name, int(group[0]))
    else:
        assert len(group) == 66
        print(name, quantiles(group, n=4, method="inclusive"))
PY
```

## Recorded run

2026-12-27 UTC. Fedora 45, Linux 7.3.8 x86-64, Threadripper 7970X, CPU 5,
performance governor, Rust 1.100.0, GCC 16.2.1. The [kernel snapshot](../../benches/external/RESULTS.md#inputs)
and the samples came from the same host. All 768 values across 64 captures
matched the C output. Each capture contained 112, 144 and 280 bytes respectively.

| Operation on all 12 fields | Kept native offsets | Typed fields |
| --- | ---: | ---: |
| Resolve once, ns | 928 [874–944] | 1,133 [1,081–1,140] |
| Read one capture, ns | 7.97 [7.41–8.05] | 8.55 [8.24–8.65] |
| Bytes retained by the three layouts | 48 | 96 |

Resolving the typed fields afresh and reading one capture took 1,176 ns
[1,146–1,186]. The comparison with retained offsets is relevant for a
caller that already resolves once. Each offset-only read checks its slice
bounds and assumes a known native representation. Typed setup checks width,
sign and kind and saves the source byte order. Neither replay path allocates.

Times are medians [middle 50%] over six rounds of eleven calibrated batches
per operation. The harness rotates operation order, checks the two decoders
against each other on every capture, and consumes each output with
`black_box`. Each batch cycles over the same 64 inputs. Both read functions
have the same non-inlined call boundary. Code generation matters at this
scale. In an earlier trial with automatic inlining, the compiler inlined
only the typed reader and it took 17 ns. These numbers exclude parsing,
sample collection, file I/O and formatting. They do not predict syscall
throughput or the cost of an attached BPF program.
