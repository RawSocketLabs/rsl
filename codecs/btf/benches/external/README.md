# Comparing standalone BTF readers

Use trusted offline inputs on Linux. The runner builds the Rust peers in a
temporary Cargo package and the C peer against the system libbpf runtime.
The main workspace links neither reference reader. No BPF program is loaded.

Requirements include Rust 1.85 or newer, Python 3.10+, a C compiler, Linux UAPI
headers with `BTF_KIND_ENUM64`, `libbpf.so.1`, Clang with BPF targets and
`llvm-objcopy`. The [recorded run](RESULTS.md) used the Linux 7.3 UAPI.
Use `--fetch` once to populate the Cargo cache from crates.io for `btf-rs`
2.0.1 if needed. The build otherwise runs offline.

From the workspace root, run the generated controls or add raw kernel sections.

```bash
set -euo pipefail
runner=codecs/btf/benches/external/run.py
python3 "$runner" --checks-only
python3 "$runner" --checks-only /sys/kernel/btf/vmlinux
python3 "$runner" --cpu 5 --rounds 6 --samples 11 \
    --json "$TMPDIR/btf-results.json" /sys/kernel/btf/vmlinux
```

Select a logical CPU available on the host. The timed workload expects one
`tty_struct.index`, a duplicate `console` and a unique byte offset for every
entry in [fields.txt](fields.txt). Use `--checks-only` for other profiles.
`--fields` can replace the table with a list of `struct.field` pairs
using simple identifiers of up to 127 bytes, up to 64 structs and 64 fields
per struct. The fixed probes still apply. The peer adapters are specific to
this workload. They check alignment, explicit widths and matching paths
through the anonymous aggregates used here.

## What is checked

1. Compile [sample.c](sample.c) to little- and big-endian objects and extract
   their raw `.BTF` sections. Generate a legacy bitfield plus 65,535- and
   65,536-entry enums followed by another definition for both header lengths.
2. Compare sorted rows keyed by local ID and declaration ordinal. Rows cover
   total non-void type count, every struct and union's name, kind, size and
   member count, every member's name, type ID, declared bit position and
   explicit width, and enum names, sizes, signs and constants. Empty names
   survive. The comparison assumes UTF-8 names without line breaks.
3. Check every synthetic enum value and the following type against the
   generator. Report explicit peer rejections of the 65,536-entry case.
   Disagreement, partial output or a crash fails the run. The Rust tests
   independently check effective offsets, legacy widths and invalid inputs.
4. Run each timed reader in a fresh process in rotating order. Snapshot each
   input once. Check all field offsets individually before timing a table.
   The C peer uses native first-match lookup. Both Rust adapters require
   uniqueness. Their results are comparable for these unique table entries.
   The duplicate probe intentionally records different semantics.

## What is measured

- Read the bytes before timing. Warm up once. Time construction and destruction
  separately with a monotonic clock. Samples include each reader's own indexes
  and checks. Readers validate different amounts of metadata.
- Calibrate each query batch to at least 2 ms, then record per-operation time.
  `hit`, `miss` and `duplicate` resolve a struct name. `resolved` looks up
  `index` on an existing handle. `single` resolves the struct and field.
  `table` groups queries by owner, resolves each owner once per pass, and
  consumes every offset. Field grouping and text output are outside the timer.
- Sample `Anonymous` in `/proc/self/smaps_rollup` immediately before and after
  the first construction while the input stays resident. This delta includes
  allocator effects and excludes the common input buffer. It measures neither
  peak usage nor a count of live allocations. `index_bytes` separately reports
  RSL's actual retained vector capacity.
- Output the median and inclusive first and third quartiles, with timings in
  nanoseconds and memory in the units indicated by each key. `--json` saves
  the raw samples, tool versions, input hashes and the temporary lockfile hash.
