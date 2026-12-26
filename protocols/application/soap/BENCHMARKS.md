# SOAP reply latency

Run the release benchmark from the workspace root. For a quick table use
`cargo bench --locked -p soap --bench replies`. To keep the raw observations
on Linux, choose an available logical CPU. The following uses the same
[distribution calculations](../../../codecs/xml/benches/external/timings.py)
as the external XML measurements.

```bash
set -euo pipefail
out=$(mktemp -d "${TMPDIR:-/tmp}/soap-latency.XXXXXXXX")
cpu=10
for run in 1 2 3; do
    taskset -c "$cpu" cargo bench --locked -p soap --bench replies -- --raw > "$out/$run.csv"
done
PYTHONPATH="$PWD/codecs/xml/benches/external" python3 - "$out" <<'PY'
from collections import defaultdict
from pathlib import Path
import csv, sys
from timings import Sample, summarize

cases = defaultdict(lambda: defaultdict(list))
for run in range(1, 4):
    with (Path(sys.argv[1]) / f"{run}.csv").open() as f:
        for row in csv.DictReader(f):
            key = row["case"], int(row["rows"]), int(row["bytes"])
            samples = cases[key][run, int(row["round"])]
            assert int(row["sample"]) == len(samples) + 1
            samples.append(Sample(int(row["ns"])))
assert len(cases) == 13
for key, rounds in cases.items():
    assert len(rounds) == 15
    stats = summarize(list(rounds.values()))
    assert stats["n"] == (3000 if key[1] == 12000 else 30000)
    print(key, stats)
PY
```

The [benchmark](benches/replies.rs) rotates case order for five rounds per
process. Each small case warms up 1,000 times per round then takes 2,000
measurements. Each large case warms up 50 times then takes 200 measurements.
The timer covers a complete call, service validation when applicable,
reading the result and dropping the model. Input generation, expected-result
assertions and output are outside the timer. The [contract tests](tests/contract.rs)
verify every value, including the final record and several late failures.
These are in-memory, single-thread timings. They exclude transport,
connection setup, storage, logging and service execution.

| Case | Work measured |
| --- | --- |
| `xml-wrapper` | Typed XML envelope and report checks on the correlated bytes. Ignores header semantics. This is the cost control. |
| `plain` | SOAP reply and report checks with the header removed. Smaller wire size. |
| `correlated` | Targeted typed header, mandatory handling, request ID, report and service checks. |
| `literal-marker` | Same with an explicit SOAP `encoding/none` attribute on Report. |
| `mandatory` | A mandatory vendor block targeted at `next`. Checks XML bytes and header before rejecting without decoding the body. |
| `late-fault` | A second entry after the last reading. The receiver drops the report and returns a local error. |
| `fault` | One correlated remote fault including two nested subcodes, translations and self-contained Detail. |

## Measurements on 26 December 2026

Rust 1.100.0, optimized profile, Linux x86-64, AMD Ryzen Threadripper 7970X,
logical CPU 10, performance governor. Three fresh process runs, 228,000
individual samples. No outliers removed. Percentiles use nearest rank.
A late call took at least 1 ms more than that case's pooled median. A run
of late calls stops at a round boundary. The 2× count includes every
call taking at least twice the median.

### Three readings or a standalone fault

All times in µs. Each row covers 30,000 calls.

| Case | Bytes | Median | p95 | p99 | Max | ≥2× | ≥1 ms late | Longest late run |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `xml-wrapper` | 742 | 3.185 | 3.515 | 3.576 | 15.414 | 106 | 0 | 0 |
| `plain` | 513 | 2.474 | 2.784 | 2.834 | 17.316 | 84 | 0 | 0 |
| `correlated` | 742 | 4.797 | 5.127 | 5.208 | 17.506 | 125 | 0 | 0 |
| `literal-marker` | 816 | 6.259 | 6.639 | 6.751 | 34.402 | 53 | 0 | 0 |
| `mandatory` | 782 | 2.003 | 2.083 | 2.113 | 13.891 | 60 | 0 | 0 |
| `late-fault` | 1,475 | 4.577 | 4.948 | 5.028 | 19.570 | 123 | 0 | 0 |
| `fault` | 1,073 | 6.530 | 6.990 | 7.251 | 48.904 | 35 | 0 | 0 |

### 12,000 readings

All times in ms. Each row covers 3,000 calls.

| Case | Bytes | Median | p95 | p99 | Max | ≥2× | ≥1 ms late | Longest late run |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `xml-wrapper` | 763,235 | 4.424 | 6.082 | 6.573 | 6.870 | 0 | 163 | 98 |
| `plain` | 763,006 | 4.371 | 5.272 | 7.104 | 7.544 | 0 | 76 | 60 |
| `correlated` | 763,235 | 4.374 | 5.137 | 6.243 | 7.393 | 0 | 60 | 18 |
| `literal-marker` | 763,309 | 4.399 | 5.171 | 6.368 | 11.562 | 1 | 88 | 35 |
| `mandatory` | 763,275 | 0.110 | 0.117 | 0.123 | 0.188 | 0 | 0 | 0 |
| `late-fault` | 763,968 | 4.549 | 5.115 | 5.300 | 6.711 | 0 | 12 | 3 |

### Interpreting the tail

The 12,000-row correlated medians by process were 4.924, 4.374 and
4.103 ms. The XML control moved in the same direction at 4.904, 4.423
and 4.050 ms. Treat the small differences between their pooled medians
as unresolved. For a three-row message, processing the headers and
checking the SOAP profile added about 1.6 µs over the XML control.

The longest large call was 11.562 ms with an explicit encoding marker.
It was the only large call at or above twice its median. There were also
streaks of smaller delays. The XML control spent 98 consecutive calls at
least 1 ms over its pooled median in one round. For a latency budget, look
at those runs and the maximum as well as p99. At 3,000 samples only three
observations lie above p99.9, too few to report that percentile reliably.
On small inputs a 2× delay can still be just a few microseconds.

In a separate diagnostic repeat with CPU and scheduler sampling, only one
of 76,000 calls exceeded its median by 1 ms. An earlier controlled test
of two workers on the same physical core moved the correlated median from
4.24 to 6.35 ms per worker. Neither diagnostic establishes the cause of
the slowest call. Record core sharing and repeat on the target hardware
before setting a latency budget.

### Regression controls

An initial version walked the entire XML document twice if it contained
an encoding marker. In five rounds the 12,000-row marked case took
6.38 ms at the median versus 4.22 ms without the marker. Stopping the
extra cursor once all possible markers are accounted for brought both
medians to about 4.05 ms in the next run. The guard only rules out work.
Foreign attributes, comments and CDATA can cause a longer walk.
[Profile tests](tests/profile.rs) cover a later illegal encoding and a
processing instruction after a legal marker.

A separate five-round comparison of the XML service suite on the merged
`10b14cda` baseline and the scoped visitor with attribute claims measured
report decoding at 4.16 and 4.09 µs, respectively. The small `xsi:type`
decode and fallback cases moved from 288 to 298 ns and 326 to 338 ns.
The ranges overlapped. Seven rotating rounds of the 12,000-row XML-only
control gave medians of 4.16 and 4.12 ms. The overlapping ranges support checking for broad
regressions. They do not establish a speedup.

## Independent wire checks

The [offline interop test](tests/interop.rs) uses two serializations of
the same Device message. The [inventory WSDL](../../../codecs/xml/benches/external/wsdl/inventory.wsdl)
uses that message for both input and output. gSOAP 2.8.142 generated the
first with the C++ client. The .NET 10 `XmlSerializer` adapter reserialized
it with the SDK 10.0.116. Both passed the generated client's response
reader and a separate .NET XSD payload check. The Rust test also exercises
namespace changes, duplicate and missing fields, and integer overflow.

An offline session classified 85 envelopes extracted from the
[W3C SOAP test collection](https://www.w3.org/TR/2007/REC-soap12-testcollection-20070427/).
The receiver recognized four matching response examples and the 13 faults
that passed the W3C envelope schema. It rejected the T27 and T28 faults
with direct text in Detail. Many samples are requests or have empty bodies
outside this profile. These counts describe that fixture selection and
do not certify SOAP conformance.
