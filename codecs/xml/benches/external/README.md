# XML and SOAP across runtimes

Run this Linux benchmark from the workspace root. It has no services or
network traffic in the measurement path. The [ordinary Rust comparisons](../../BENCHMARKS.md)
need none of the tools below.

## Run the primary comparison

Install the workspace toolchain with the locked Cargo dependencies cached,
Python 3.10+, GNU time at `/usr/bin/time`, pkg-config, a C++23 compiler
(`g++` with `std::ispanstream`), [gSOAP](https://www.genivia.com/doc/guide/html/index.html)
(`soapcpp2`, `wsdl2h`, `gsoap++` development files and imports), and the
.NET 10 SDK. Set `GSOAP_IMPORT` if the imports are outside
`/usr/share/gsoap/import`. The runner builds the Rust bench offline, generates
the C++ serializers in a temporary directory and builds a framework-only
.NET application. No generated code or external libraries ship in the crate.

```bash
set -euo pipefail
suite=codecs/xml/benches/external
out=$(mktemp -d "${TMPDIR:-/tmp}/xml-compare.XXXXXXXX")
python3 -B -m unittest discover -s "$suite"
python3 -B "$suite/run.py" --out "$out/check" --check
python3 -B "$suite/run.py" --out "$out/primary"
```

Each output directory must be new or empty. The default CPU is the first
allowed by process affinity. Specify `--cpu N` to pin all workers to the
same idle logical CPU. Keep its SMT sibling idle too. Use `--rows 1 1024`
or `--rows 12000 20000` to restrict timings. Every run checks all sizes.
Use `--warmups`, `--samples` and `--rounds` for controlled repeats. A quick
smoke run with `--rounds 1 --warmups 1 --samples 3` verifies the pipeline
but cannot estimate a tail.

To investigate a rare event, keep the preflight and increase only the
relevant sample counts. The following run gathers 10,000 observations
per large Rust case. Include `--extended` when selecting any optional
adapter. All primary toolchains are still required.

```bash
set -euo pipefail
python3 -B "$suite/run.py" --out "$out/long" --adapter rsl rsl-deny \
    --rows 12000 20000 --samples 2000
```

### Isolate content-dependent costs

Run `python3 -B "$suite/run.py" --shapes --out "$out/shapes"` separately.
It fixes the SOAP inventory at 1,024 devices and records distinct workload
names for each input shape. It can also run with `--extended`.

* Compare `indented`, `compact`, `local-prefix`, `cdata` and `references`
  to isolate changes in wire spelling. Each must decode to the same
  inventory. The local declaration repeats the device namespace on every
  sibling. The reference case encodes the common model text with numeric
  character references.
* Compare `plain`, `unicode`, `dense` and `skewed` for both reads and
  writes. Each adds 163,840 bytes to the document. Plain adds 160 ASCII
  bytes per model. Unicode uses multibyte characters. Dense uses 32
  escaped ampersands per model, so decoded strings are shorter. Skewed
  puts the entire extra ASCII payload in the first model. These cases
  separate equal wire length from equal field length or equal work.

### Check the effect of .NET compilation settings

The primary comparison disables tiered compilation. To time the .NET
worker with [tiering enabled](https://learn.microsoft.com/en-us/dotnet/core/runtime-config/compilation#tiered-compilation),
the runtime default, use the same CPU and inputs. Compare the `dotnet`
rows in the two output directories. The control runs separately, so
repeat small differences before drawing conclusions.

```bash
set -euo pipefail
python3 -B "$suite/run.py" --adapter dotnet --dotnet-tiered --out "$out/tiered"
python3 -B "$suite/run.py" --adapter dotnet --dotnet-tiered --shapes --out "$out/tiered-shapes"

# Rotate all primary adapters together. Obtain p99.9 for each large case.
python3 -B "$suite/run.py" --dotnet-tiered --rows 12000 20000 \
    --samples 2000 --out "$out/tails"
```

With tiering on, each .NET worker completes both the normal warmup count
and at least 15 seconds of warmup before measuring. We observed large
changes in speed with only a count or a five-second floor.
An explicit `--warmups N` requests exactly N warmups, disabling that floor.
For example, add `--rows 20000 --warmups 75` to reproduce the initial
large-report control. Keep both sets of measurements when diagnosing a
short-lived program. Check the first and last quarter medians even with
the longer warmup. No fixed duration guarantees a stable JIT.

## Add coverage independently

* `--w3c /path/to/xmlts20130923.zip` checks a local, hash-pinned
  [W3C XML Test Suite](https://www.w3.org/XML/Test/) archive. The
  [selection](conformance.py) targets XML 1.0 Fifth Edition, UTF-8,
  namespace-compatible inputs, no DOCTYPE and no external entities.
  RSL's event reader through EOF, indexed document and Python's namespace-aware
  Expat must agree with each expected acceptance. The catalog's `invalid`
  means a validity failure, so well-formed examples in that class are accepted.
  All 68 accepted cases are in that class. The other 197 must be rejected.
  No catalog cases marked `valid` survive these filters. Positive binding
  checks come from the generated fixtures and interoperability tests. The
  265 verdicts do not establish full XML conformance or data-model equivalence.
* `--extended` adds Go's `encoding/xml`, JAXB RI, the JDK StAX reader, Expat,
  libxml2 (reader, SAX2, DOM) and pugixml. Provide Go, a JDK with
  `jdk.compiler`, development packages for `expat`, `libxml-2.0` and
  `pugixml`, and a directory `JAXB_DIR` with the six jars in
  [jars.sha256](peers/jars.sha256). The runner verifies every hash before
  loading the jars. The optional peers use the valid fixture domain only.
  For instance the Java model uses signed integers for the positive serial
  numbers. It does not participate in the unsigned boundary tests.

The following commands use the shell variables from the first block,
populate a new cache from Maven Central and W3C, then run both options.

```bash
set -euo pipefail
export JAXB_DIR="$out/jars"
mkdir "$JAXB_DIR"
for artifact in \
    org/glassfish/jaxb/{jaxb-runtime,jaxb-core,txw2}/4.0.6 \
    com/sun/istack/istack-commons-runtime/4.1.2 \
    jakarta/xml/bind/jakarta.xml.bind-api/4.0.2 \
    jakarta/activation/jakarta.activation-api/2.1.3
do
    package=${artifact%/*}
    jar="${package##*/}-${artifact##*/}.jar"
    curl -fsSL "https://repo.maven.apache.org/maven2/$artifact/$jar" -o "$JAXB_DIR/$jar"
done
curl -fsSL https://www.w3.org/XML/Test/xmlts20130923.zip -o "$out/xmlts.zip"
python3 -B "$suite/run.py" --extended --w3c "$out/xmlts.zip" --out "$out/all"
```

## Compare like operations

| Workload | What one call does | Primary | Extra |
| --- | --- | --- | --- |
| `report-read`, `soap-read` | UTF-8 bytes to an owned typed model | RSL default and deny, gSOAP, .NET | Go, JAXB |
| `report-write` | Prepared model to a fresh compact UTF-8 buffer | RSL, gSOAP, .NET | Go, JAXB |
| `soap-write` | Prepared envelope to a fresh compact UTF-8 buffer | RSL, gSOAP, .NET | — |
| `ids` | Parse the whole report and return the count and sum of unqualified IDs | RSL, .NET | Go, StAX, Expat, libxml2 reader and SAX2 |
| `tree` | Build and release an in-memory index or tree of a report | — | RSL, pugixml, libxml2 DOM |

The [Rust fixture builders](../cross_library.rs) supply 1, 1,024 and 20,000
readings or 1, 1,024 and 12,000 devices. Reports contain signed temperatures,
IDs, escaped names and booleans. SOAP 1.2 inventory uses two namespaces,
unqualified attributes, escaped text, serial numbers and indentation.
[SHA-256 pins](fixtures.py) protect both large inputs. The compact output
length is the appropriate size for write throughput.

* The preflight decodes and re-encodes each typed fixture. The result must
  match all compact bytes, allowing only a swap of the two SOAP root
  declarations. Go and JAXB participate only in SOAP **reads** and compare
  expanded names and values on that input. The fixture has no QName-valued
  content. ID scans must produce the expected count and sum. Tree checks
  visit ordered IDs and decoded sensor names outside timing. Tree ownership,
  namespace semantics and validation differ.
* RSL uses `from_slice` or a reused decoder with `ExtensionPolicy::Deny`.
  gSOAP uses generated C++ value types in strict tree mode, an expected root
  and an explicit length guard. [XmlSerializer](https://learn.microsoft.com/en-us/dotnet/api/system.xml.serialization.xmlserializer?view=net-10.0)
  uses a DTD-prohibiting `XmlReader` drained to EOF. Writing includes obtaining
  the owned result, including .NET's `MemoryStream.ToArray()`.
* The bulk envelope is an XML binding with repeated body children. Separately,
  [a document/literal WSDL](wsdl/inventory.wsdl) generates a gSOAP client for
  a single `RegisterDevice` operation. Its request contains Unicode, an
  ampersand and the largest unsigned 32-bit serial. The generated client
  verifies each field in RSL and .NET replies, plus a separate SOAP
  `Receiver` fault. This exchange is untimed and uses memory streams. There
  is no HTTP, network, WCF or end-to-end RPC in these numbers.
* A separate [.NET schema check](https://learn.microsoft.com/en-us/dotnet/api/system.xml.schema.extensions.validate?view=net-10.0)
  compiles the WSDL's embedded XSD and checks the single `Device` in that
  request, both replies and 19 probes. It requires the expected outcome on
  each except `plus-uint`, where it records the runtime's treatment of a
  leading sign. This check covers the payload only. No schema validation runs
  inside the timed operations.

## Distinguish XML acceptance from a valid reply

The [44 probes](fixtures.py) use a one-device message with ID 37, so a
missing ID cannot look correct by defaulting to zero. Eleven inputs must
produce the same binding result across all four primary adapters. Other inputs have
explicit expectations for RSL and record the external stacks' behavior.
An unexpected process failure stops the run.

* A zero-or-more `Device` field can turn a wrong namespace or a SOAP
  `Fault` into an empty inventory when the binding ignores extensions.
  A fault **beside** a device can even leave the expected list intact.
  Model the [success or fault choice](../../GUIDE.md#handle-a-soap-reply-or-fault)
  and check the operation's required cardinality. The
  [telemetry tests](../../tests/telemetry.rs) exercise both sibling orders.
* Rejecting all unknown content is useful for a closed model. A SOAP node
  also needs [role and mandatory-header processing](https://www.w3.org/TR/soap12-part1/#procsoapmsgs).
  Handle known blocks and fault on unsupported mandatory blocks targeted
  at the node. Preserve optional extensions when forwarding.
* All four bindings accept the processing instruction in `legal-pi`.
  It is legal XML. [SOAP 1.2 §5](https://www.w3.org/TR/soap12-part1/#soapenv)
  forbids it for an initial sender and recommends a `Sender` fault on
  receipt. Check processing instructions at the event layer if implementing
  that receiver rule.
* Deserialization alone cannot enforce an XSD sequence or every business
  invariant. Try switched fields, qualified versus missing IDs, duplicate
  scalars, out-of-range values and an explicit nil on a required string.
  Use `Option<Nullable<T>>` when absence, nil and a value differ.
* Check complete consumption. The gSOAP benchmark requires a suffix-free
  fixture. Its byte-count guard reports `suffix` for both a second root
  and a legal epilog comment. This guard cannot decide whether that suffix
  is valid XML. On RSL use exact decoding for a complete message.
* Send `100000` for an unsigned serial. The published
  [XSD 1.0 description](https://www.w3.org/TR/xmlschema-2/#unsignedInt)
  specifies decimal digits. [XSD 1.1](https://www.w3.org/TR/xmlschema11-2/#unsignedInt)
  allows `+100000`. The bindings disagreed about this spelling.

The [codec scope](../../README.md#choose-an-entry-point) is UTF-8 XML 1.0.
WSDL code generation, XSD validation, MTOM/XOP attachment resolution,
WS-Addressing, signing and canonicalization are outside this crate. The
untimed controls exercise gSOAP WSDL generation and .NET payload validation.
The timed cases exclude these facilities. Separate Rust
tests cover [QName values](../../tests/qname.rs), [xsi:type](../../tests/xsi_type.rs),
[multilingual faults and nil](../../tests/interoperability.rs),
[preservation](../../tests/policy.rs) and [async transports](../../tests/asynchronous.rs).

## Interpret the evidence

One process handles one operation, adapter, size and round. Five rounds
rotate the adapter order. Each observation is wall time for one call.
Inputs, serializers, build steps, initial model setup for writes, file I/O
and printing sit outside the clock. Native destruction and gSOAP context
cleanup occur inside it. Managed results stay live through the clock read
and are collected naturally. No collector is forced. Collection and runtime
compilation can still occur inside a call.

| Rows | Warmups per process | Measured per process | Total per adapter and operation |
| ---: | ---: | ---: | ---: |
| 1 | 30,000 | 10,000 | 50,000 |
| 1,024 | 1,500 | 1,000 | 5,000 |
| 12,000 | 125 | 200 | 1,000 |
| 20,000 | 75 | 200 | 1,000 |

The main run uses the same warmup count for every adapter in a case. With just 500
warmups the first run included a JVM compilation stall near two seconds on
one-row JAXB reads. See [the measurements](RESULTS.md) for the diagnostic
repeat and the resulting change in methodology.

* `environment.json` records revision, dirty state, host, CPU, tool versions
  and run selection. .NET uses one processor with tiered compilation disabled
  unless `--dotnet-tiered` is given.
  Go uses one processor. Java uses one processor, serial GC, a 256–512 MiB
  heap and synchronous compilation (`-Xbatch`).
* `summary.csv` pools individual calls, including every slow one. Look at the
  median, median absolute deviation, p95, p99, maximum, counts at least
  2× and 5× median, calls at least 1 ms over median and the range of
  per-process medians. Nearest-rank
  percentiles require five observations above the rank. The p99.9 field
  (`p999_ns`) stays empty below 5,000 calls. With 1,000 calls,
  p99 leaves **ten** calls above its rank. A single severe delay can go
  unnoticed there. A large ratio on a sub-microsecond call can also be
  small in absolute time.
* `duration_ns` sums all measured call durations. For sustained processing,
  divide `n × bytes` by the sum in seconds. This excludes gaps between calls.
  The `ge_2x` and `ge_1ms_over_median` counts have two companion fields.
  `_time_share_pct` gives the share of this time spent in qualifying calls,
  including their full duration. `_max_consecutive` shows the longest
  uninterrupted sequence of them within one process. A recurring single
  delay can consume more total time than one long burst.
* `samples.csv` retains nanoseconds in execution order. Match the one-based
  `worst_round` and `worst_sample` within the same operation, size and
  adapter. .NET reports current-thread allocated bytes and process-wide
  collection and pause deltas around each call. `gc_ge_2x` counts slow calls
  coinciding with a generation 0 collection, including higher collections.
  Coincidence is evidence for further investigation. Blank counters mean
  unavailable.
* `processes.csv` records actual warmups, sample count, median and maximum.
  The medians of the first and last quarters show drift within a round
  when each quarter includes at least five calls. GNU time supplies
  switches, page faults and peak resident KiB. The summary takes the maximum
  process peak. This includes runtime, input, setup, warmup, allocator and
  sample buffers. Process totals include printing and cannot attribute a
  particular spike. When available, sibling busy and total ticks from
  `/proc/stat` bracket each worker, including startup. A high busy fraction
  can justify a repeat on another core. Short runs may have too few ticks
  to be meaningful. RSS cannot substitute for per-call allocations.
* `probes.csv` reports **match** or **different** for an accepted input by
  comparing the re-encoded bytes with the expected result. A difference
  can reflect a changed value or spelling. **Rejected** denotes a decoder
  error and **suffix** denotes bytes left by the gSOAP binding. The
  separate `payloads.csv` records .NET schema verdicts. The optional
  `xmlts.csv` records each W3C verdict.

Inspect absolute delays, recurrence across processes and sample position
before attributing a regression. Reproduce on a quiet host with the same
runtime flags, then change one variable such as warmup length. A sequence
of isolated in-memory calls cannot measure queueing, backpressure or request
latency under load. Use the [stream and Tokio tests](../../BENCHMARKS.md)
for transport behavior. Never use these host-specific timings as CI limits.
