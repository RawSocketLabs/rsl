# XML benchmark protocol

Run from the workspace root with the pinned toolchain. The release-mode
[benchmark](benches/soap.rs) needs the default features. Run the matching
correctness tests before interpreting changes.

```sh
cargo test --locked -p xml --lib --test records --test record_encoding --test stream --test telemetry --test xsi_type --test qname
cargo bench --locked -p xml --bench soap -- --scalars-only
cargo bench --locked -p xml --bench soap -- --records-only
cargo bench --locked -p xml --bench soap -- --record-encode-only
cargo bench --locked -p xml --bench soap -- --service-only
cargo bench --locked -p xml --bench soap -- --receive-only
cargo bench --locked -p xml --bench soap -- --scanner-only
cargo bench --locked -p xml --bench soap -- --dispatch-only
cargo bench --locked -p xml --bench soap -- --replay-only
cargo bench --locked -p xml --bench soap -- --bulk-only
cargo bench --locked -p xml --bench soap -- --fields-only
cargo bench --locked -p xml --bench soap -- --xsi-only
cargo bench --locked -p xml --bench soap
```

## What gets timed

The harness calibrates on 64 operations, targets 20 ms per batch and prints
the median, minimum and maximum ns per operation across seven batches.
Results are consumed with `black_box` and destruction is timed. Setup and
fixture checks happen before timing. Each row describes a complete operation.
Read the case before converting the byte column to throughput.

| Cases | Workload |
| --- | --- |
| `write_records_first_{0,2}` | Build an encoder and emit the SOAP opener plus the first device. Bytes count that prefix only. The final number gives spaces per indentation level. |
| `write_records_whole_*`, `write_records_drain_{1,65536}_*` | Encode 12,000 prebuilt devices, compact or indented. Compare whole-document allocation with per-record and 64 KiB drains into a black-box sink. Check byte equality before timing. Use `--record-encode-only` with the benchmark and comparison tool. |
| `records_whole`, `records_{copy,direct}_{37,8192}` | A 12,000-device SOAP body. Decode and sum all serial numbers. The incremental cases include a 16 KiB window and finalization. Both paths copy from a slice to isolate decoder costs. |
| `records_first_{copy,direct}` | Create the stream, supply 512 bytes and consume just the first device. This measures latency before EOF. |
| `records_bytewise` | A 32-device document split at every byte to expose repeated scanning. Use `--records-only` with the benchmark or comparison tool. |
| `records_qname_{16,16384}` | Decode 1,024 qualified records from 8 KiB chunks. Each QName value uses the same short or long namespace declared on the container. This exposes repeated URI copies across records. |
| `--strings-only` | Compare `*_str` with `*_decode` on identical payloads. Conversion to UTF-8 text happens outside timing. Compare `ascii_utf8_only` (standard library) with `textvalidate` (reader construction including XML character checks) on the same 256 KiB ASCII document. |
| `--scalars-only` | Run scalar and payload cases with the benchmark or comparison tool. `scalar_u32` writes 1,024 integers. `scalar_strings_N` reuses the destination for up to 1,024 entries with an N-byte attribute and an N-byte text field containing Unicode and an ampersand. Each field type totals at most 64 KiB. Compare the 15/16-byte validation and 40/41-byte staging boundaries. |
| `bool_*` in `--scalars-only` | Compare default and field-specific encoding and decoding on the same 1,024 rows with one numeric attribute and one numeric child. The benchmark checks identical bytes and values before timing. `bool_signed_decode` exercises longer signed integers on the child. |
| `escape_*` in `--scalars-only` | Preallocated output for dense and sparse attributes, one escape per 256-byte block, dense-to-sparse transitions without clean blocks, and alternating clean and fully escaped blocks. Check these against `scalar_strings_4` through `scalar_strings_41`, `plain_text_encode` and `escaped_text_encode` before accepting sparse gains. |
| `--bulk-only` | Sparse Unicode and ASCII references, dense escapes, a long literal followed by an escape burst, binary and list codecs, mixed and repeated prefixes, hash collisions and duplicate rejection. Use the same flag with the comparison tool. |
| `report_decode`, `report_encode` | [Handwritten report](examples/telemetry/report.xml) and modeled re-encoding with selected prefixes. Unknown data and whitespace can change the output length. |
| `report_capture`, `report_replay` | Preserved capture including two extensions, then replay from a prebuilt capture. Bytes refer to the source. |
| `exact_append_N`, `exact_slice_N`, `exact_short_16x_N` | Replay an immutable archive with 1 or 128 devices into a reusable vector or fixed slice. The short case times **16** rejected calls to a slice one byte too small. Its byte column is the size of one archive. Compare with the allocating `replayExactN` cases in the full suite. |
| `captureRows_*` | Capture 128 rows of escaped integers. Fixed widths 4, 5 and 17, alternating 17/1, 8/1, 9/10, 17/18 and 5/17, and a repeating 1–32 ramp exercise rounded predictions, abrupt changes and missed hints. Setup checks values and byte-exact replay. The unit test `wide_hints_bound_capacity_and_growth_even_after_a_miss` counts capacity changes independently of timings. |
| `replayRows`, `replayRows_wide`, `roundTripRows_*`, `replay_*`, `roundTrip_*` | Replay 128 rows of five or seventeen scalars and 512 fields in source order, reordered, interleaved or separated by extensions. The `late` case matches 255 children before switching to indexed lookup. Setup checks byte identity. Round trips include capture and replay. |
| `report_fault_stream37` | One report and one multilingual fault, drained in 37-byte chunks including finalization |
| `stream_{attr,comment,cdata,pi}_{plain,dense}` | Frame and decode 60 KiB spans in 1,460-byte reads. Dense spans contain only `>` to stress unsuccessful terminator checks. Comments, CDATA and processing instructions also cover embedded XML (`embedded`), alternating `>x` (`alternating`) and false terminator prefixes (`near`). Compare these with plain spans, small messages and the receive suite to detect costs on ordinary traffic. |
| `stream_short_sections` | Frame and decode 1,024 samples in a single read. Each carries a short quoted attribute, comment, processing instruction and CDATA value. This checks lookahead costs when one terminator quickly follows another. |
| `stream_small`, `stream_close_*` | Repeated messages on one stream, exact and spaced endings, fragmented tags, mismatches and truncation. `--scanner-only` includes these cases, the span cases and the receive suite. |
| `dispatch_{four_misses,peek_miss}_*` | Reject four models per complete frame, or peek successfully then reject a model. Both cases consume the report and fault with the correct model. Compare with `try_retry` and `try` to track single misses and first matches. |
| `dispatch_{scan,exact,try,peek_next,try_retry,peek_retry}_*` | One report and fault in 37-byte reads or one batch. Compare scan with exact lengths, successful dispatch with peek then consume, and rejection followed by a second model. Includes buffering, both owned values and finalization. |
| `ingest_{copy,direct}_8192` | Buffer 32 report and fault pairs in 8 KiB reads including growth, without parsing. Setup compares the entire committed slice. |
| `read_{copy,direct}_{37,8192}` | Same 64 messages with typed decoding, draining, EOF and finalization. Both paths use an in-memory reader. The copy path reuses caller scratch space. No socket or kernel costs are measured. |
| `xsi_*` | Literal and expanded selectors on identical XML, generated prefixes, escaped values, an unknown type and a rejected prefix |
| `roundTrip*`, `placement_*`, `stream*` | SOAP workloads at multiple sizes, local versus root bindings and framing |
| `qname_list_*` | 4,096 names sharing one declaration with a short or large namespace. Setup checks shared URI storage. |
| `attr_strict_256`, `attr_capture_256` | 256 one-attribute rows, with unknown-name rejection or preserved capture |
| `writer_*`, `attr*`, `close_*` | Attribute width, collisions, recovery, namespace lookup and closing tags |
| `validate*`, `scan*`, `document*`, `navigate*` | Character checks, event walking, indexing and lookup in an already built index |

The encoder unit test `retained_capacity_is_independent_of_record_count`
compares high-water buffer and layout capacities at 30,000 and 300,000
records with fixed-size batches. Use a separate allocation probe around
`write_records` and `Encoder::to_vec` to measure transient allocations.
Build the report and encoder before counting, drop the output before
stopping, and exclude the correctness pass and all transport I/O.

## Compare two revisions

Use the **same benchmark source, fixtures, build profile, compiler, features
and host** for both library revisions. If a benchmark is new, add it before
building the baseline. Save each binary outside the checkout before rebuilding.
Cargo prints its path with the following command.

```sh
cargo bench --locked -p xml --bench soap --no-run
```

Copy the printed executable to a distinct path for each revision. Supply the
two saved paths to the [comparison tool](benches/compare.py) using Python 3.
On Linux, pin the driver with `taskset -c` on an available core. Its child
processes inherit affinity. Pause other CPU-heavy work during measurement.

```sh
python3 -B codecs/xml/benches/test_compare.py
python3 codecs/xml/benches/compare.py "$BEFORE" "$AFTER" --service-only --pairs 5
python3 codecs/xml/benches/compare.py "$BEFORE" "$AFTER" --record-encode-only --pairs 5
```

For writer changes, run both comparisons. Track `report_encode` for ordinary
documents and compare each incremental drain against the whole document
with the same indentation. Divide their time difference by 12,000 for the
incremental overhead per device. Check both absolute times as well, since
the two paths share opening and closing code.

For `cross_library` or `async_io`, save two binaries of the same benchmark
and run the tool without a scope flag. The output distinguishes repeated
case names by record count, for example `xml-text@1` and `xml-text@20000`.

```bash
set -euo pipefail
python3 -B codecs/xml/benches/compare.py "$BEFORE" "$AFTER" --pairs 5
```

The tool alternates run order, checks case names and byte lengths, and reports
the median of each binary's per-run medians. Negative percentages mean less
time. `faster_pairs` counts direct wins within pairs. It is a consistency check,
not a statistical confidence interval. Inspect changed byte lengths separately
and verify the actual decoded values and output spelling before comparing.

Use the focused suite to iterate, then run the full suite for collateral costs.
Inspect ordinary strings, large escaped data, malformed inputs, frequent
streaming misses and preservation alongside the changed operation. Repeat
surprising results on an idle host. Avoid fixed nanosecond assertions in unit
tests. Keep deterministic checks for wire identity, ownership, bounded work
and recovery in the test suite.

## External XML and SOAP comparisons

The [external runner](benches/external/README.md) compares owned UTF-8
decoding and compact encoding with gSOAP and .NET. It checks a generated
SOAP 1.2 client, tests ambiguous inputs and records each call, including
outliers. [Recorded measurements](benches/external/RESULTS.md) cover
latency tails, memory, runtime settings and changes in XML content.
Optional adapters cover Go, Java, Expat, libxml2 and pugixml.
Use its per-call percentiles for latency and the batched Rust benchmarks
below for local tuning. Both use the same large report and inventory.

## Cross-library comparison and blocking reader memory

Run the [comparison](benches/cross_library.rs) on a quiet host. The XML
crate uses quick-xml with Serde and roxmltree only as dev-dependencies.
The first command checks the fixtures without timing in a debug build.

```bash
set -euo pipefail
cargo test --locked -p xml --features std --bench cross_library
cargo bench --locked -p xml --features std --bench cross_library
cargo bench --locked -p xml --features std --bench cross_library -- --soap
```

The report cases use 1, 1,024 and 20,000 readings with attributes, escaped text,
signed integers and booleans. The largest has 80,001 elements, within the
default 100,000 limit. Before timing, require identical serialized bytes,
equal owned models from strings, readers and incremental collection, and
matching row counts and sensor values from both trees. Run one warmup
and eleven samples in alternating order. Output is median nanoseconds
per document with the minimum and maximum. Result destruction is timed.
Fixture setup, verification and filesystem I/O are excluded.

* `*-text` decodes a validated string. `*-write` creates an owned string.
* `*-ids` walks pull events to EOF without building a model. Both readers
  count readings and sum literal decimal IDs. The fixture has no prefixes.
  The quick-xml event reader can skip decoding unrelated text. The XML
  reader still normalizes text, resolves namespaces and enforces limits.
* `xml-index` and `roxmltree` build document trees without timing queries.
  The parsers have different validation and representation contracts.
* `*-reader` decodes a byte slice through the blocking reader API.
  `xml-collect` produces the same owned report from an incremental decoder
  with 8 KiB reads. `xml-drain` drops each record immediately and validates
  the suffix. Only use this last comparison when retaining a model is optional.
* The full run also includes a 2,011,914-byte indented SOAP 1.2 document.
  Use `--soap` to isolate it. The envelope and 12,000 inventory devices use
  different prefixes declared on the root. Each device has an unqualified
  ID, escaped text, a serial number and a boolean. The two typed decoders
  must return the same model. `xml-soap-drain` must yield the same ordered
  devices through a 16 KiB window and finish successfully. The XML model
  checks namespace URIs. The Serde model selects fields by local name.
  Matching results on this fixture do not establish equivalent validation.

### Peak resident memory

On Linux, use GNU time and jq. Run the binary directly so Cargo and fixture
generation cannot contribute to the measured process peak. Choose an
available CPU for both the timing run and the memory runs.

```bash
set -euo pipefail
cpu=10
dir=$(mktemp -d "${TMPDIR:-/tmp}/xml-cross.XXXXXXXX")
bin=$(cargo bench --locked -p xml --features std --bench cross_library \
    --no-run --message-format=json | jq -r \
    'select(.target.name=="cross_library" and .executable!=null) | .executable')
taskset -c "$cpu" "$bin" --bench
"$bin" --fixture > "$dir/report.xml"
size=$(wc -c < "$dir/report.xml")
for run in {1..9}; do
    for mode in input model reader sized quick-reader collect drain xml-text quick-text xml-index roxmltree; do
        /usr/bin/time -a -o "$dir/rss" -f "$mode %M" taskset -c "$cpu" \
            "$bin" --rss "$mode" "$size" < "$dir/report.xml"
    done
done
sort -k1,1 -k2,2n "$dir/rss" | awk 'NR % 9 == 5'
```

Each result is median peak process RSS in KiB, including the runtime and
allocator. The reader cases consume redirected stdin without a retained
source string. Text and tree cases retain one. The `input` and `model`
controls read only the file or generate only the model. Their capacities
can differ from decoding, so do not subtract them as exact allocation counts.
The `sized` experiment reads exactly the supplied fixture length, checks
EOF, then decodes the byte slice. Only supply a trusted fixture size.

### Local reference measurements

Rust 1.100.0, Threadripper 7970X, CPU 10, quick-xml 0.42.0 and roxmltree
0.21.2. Use the same benchmark source on both revisions. The table reports
the median of five alternating pairs of runs, each with eleven timed
samples. Peak RSS is the median of nine separate processes on the optimized
revision. The report has 20,000 readings and 2,385,417 bytes.

| Operation | XML at `15f989b4`, ms | Optimized XML, ms | Peer, ms | XML / peer peak KiB |
| --- | ---: | ---: | ---: | ---: |
| Decode string | 11.91 | 7.57 | 14.24 | 6,220 / 6,264 |
| Encode string | 4.28 | 3.77 | 4.74 | — |
| Scan reading IDs | 8.37 | 4.52 | 4.59 | — |
| Blocking reader | 11.95 | 7.63 | 19.03 | 6,220 / 4,184 |
| Incremental collection | 19.44 | 12.52 | — | 4,204 / — |
| Incremental drain | 19.01 | 12.30 | — | 2,668 / — |
| Build tree (peer is roxmltree) | 6.99 | 5.12 | 7.74 | 13,404 / 16,956 |
| SOAP decode string | 6.41 | 5.38 | 12.30 | — |
| SOAP incremental drain | 13.16 | 9.42 | — | — |

Use the ordinary reader for throughput. Exact sizing still took 5,740 KiB
because the full input remains live while building the model. Individual
peaks ranged from 5,700 to 6,292 KiB and overlapped the ordinary reader.
For large repeated children under a known container, collecting retained
the result with about a third less peak memory at a 64% time cost here.
Draining requires provisional processing until `finish()` succeeds. These
numbers describe the fixtures on this host. Keep CI checks deterministic.

The `--scalars-only` and `--replay-only` runs used three alternating pairs,
each with seven timed batches. Copying a 19,213-byte exact archive to a
fixed slice took 234 ns (previously 515 ns). Rejecting a short slice now
checks capacity before copying any bytes. Use `Decoded::as_bytes()` to
borrow the original document when no copy is needed.

Switching from dense to sparse escapes in `escape_transition` took 9.8 µs
(previously 19.8 µs). The long punctuation burst in `burst_encode` took
26.6 µs (previously 25.6 µs). Mixed Unicode and frequent escapes in
`escaped_text_encode` took 60.2 µs (previously 56.7 µs). Keep these cases
alongside the sparse workloads when changing the writer. GNU `size` reported
2.4–3.1% larger text sections across the three benchmark executables.
Application code size depends on which paths it uses.

## Tokio adapters

```bash
set -euo pipefail
cargo test --locked -p xml --features tokio --bench async_io
cargo bench --locked -p xml --features tokio --bench async_io
```

The [async benchmark](benches/async_io.rs) uses one current-thread runtime
outside the timed loops. It checks complete transfers before measuring 1,
1,024 and 20,000 readings. Compare paired blocking and async finite reads,
writes and framed reads on identical data. Reads start from a byte slice.
Writes reuse the destination vector and include document staging. Framed
reads start with a fresh stream. The records case drains to EOF through
a 16 KiB window, then checks the summary. The duplex case includes setup,
encoding, 64-byte transport backpressure and framed decoding.

The largest Tokio report uses a separate 1,137,797-byte fixture with one
numeric attribute and an escaped text label per row. `quick_staged_read`
reads through Tokio into a string with the same byte limit, then calls
quick-xml's synchronous Serde decoder. `quick_staged_write` serializes to
a string and calls `write_all`. Check equal models and identical wire bytes
before timing. These cases compare finite typed transfers in memory. They
exclude socket latency and do not measure quick-xml's async event reader.

On the same host with the locked versions above, the 20,000-row finite
Tokio read took 3.54 ms, compared with 4.99 ms at `15f989b4` and 6.73 ms
for staged quick-xml. The corresponding writes took 1.70, 1.79 and 3.02 ms.
The framed read fell from 5.68 to 4.26 ms and the record drain from 10.00
to 6.78 ms. Use the duplex case to include repeated suspension and resumption.

Track median nanoseconds per operation and the range of eleven samples
after warmup. Compare only matching modes and sizes on the same host.
Run the async integration tests for deterministic cancellation, partial
write, buffering and scheduling checks. Wall-clock cutoffs are unsuitable
for shared CI workers.
