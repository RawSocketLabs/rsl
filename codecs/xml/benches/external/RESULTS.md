# External XML measurements

**RSL's clearest advantages were write speed and consistent read times.**
In the large comparison with gSOAP and tiered .NET, default RSL had the
lowest median in each round for every shared operation. .NET came within
about 4% of RSL on typed read medians. The 20,000-reading report showed
a wider difference at p99, with 8.12 ms for RSL, 11.24 ms for gSOAP and
31.22 ms for .NET. Small gaps on one machine may change on another.

Jump to [large documents](#large-documents), [smaller messages](#small-and-medium-documents),
[changes to the wire](#vary-the-xml-while-holding-device-count-fixed) or
[SOAP integration gaps](#what-still-belongs-in-a-soap-driver).

## Run conditions

On 26 December 2026, the [external runner](README.md) used logical CPU
10 on an AMD Ryzen Threadripper 7970X with the performance governor.
The system ran Linux 7.3.8, Rust 1.100.0, GCC 16.2.1, gSOAP 2.8.142 and
.NET 10.0.16 (SDK 10.0.116). The extended run used Go 1.27.5, OpenJDK
25.0.5.1, JAXB RI 4.0.6, Expat 2.11.0, libxml2 2.15.4 and pugixml 1.16.

* At `b0c2fe05`, the large comparison used
  `--dotnet-tiered --rows 12000 20000 --samples 2000`. The same revision
  measured the other .NET cases with `--adapter dotnet --dotnet-tiered`
  and either `--rows 1 1024` or `--shapes`. Tiered .NET workers warmed up
  for at least 15 seconds before timing.
* The main comparison (`--extended`) and the first shape run (`--shapes`)
  used `6bcdc58a` with tiering off. The summarizer at `76e33f7b` recomputed
  delay counts, time shares and streaks from the original observations.

Typed reads decode UTF-8 into an owned model. Writes start from a prepared
model and return a new compact byte buffer. These measurements exclude
network traffic, HTTP, service dispatch, client generation and XSD validation.
Reproduce on the intended host before setting a latency budget.

## Large documents

Each row has 10,000 measured calls in five fresh processes. Adapters
rotated within each round. Times are in milliseconds. The counts use
each row's median. **≥2×** counts calls taking at least twice that long.
**+1 ms** counts calls taking at least 1 ms longer. The rate uses input
bytes for reads and compact output bytes for writes, divided by the
median. Peak MiB is maximum process RSS, including warmup.

| Document | Adapter | Median | p95 | p99 | p99.9 | Max | ≥2× | +1 ms | MiB/s | Peak MiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SOAP decode | RSL | 5.92 | 5.98 | 6.08 | 8.63 | 9.40 | 0 | 33 | 324.2 | 5.7 |
| SOAP decode | RSL deny | 6.09 | 6.18 | 6.24 | 7.03 | 9.55 | 0 | 10 | 315.1 | 5.7 |
| SOAP decode | gSOAP | 8.32 | 8.49 | 8.69 | 9.85 | 14.14 | 0 | 14 | 230.6 | 8.8 |
| SOAP decode | .NET | 6.12 | 14.69 | 15.62 | 16.96 | 47.18 | 775 | 1,582 | 313.7 | 93.2 |
| SOAP encode | RSL | 2.88 | 2.92 | 2.95 | 3.12 | 5.79 | 1 | 1 | 543.6 | 7.1 |
| SOAP encode | gSOAP | 4.83 | 4.90 | 5.16 | 8.72 | 10.13 | 2 | 87 | 323.6 | 11.7 |
| SOAP encode | .NET | 5.61 | 7.39 | 9.96 | 11.33 | 13.24 | 12 | 1,009 | 278.6 | 160.8 |
| Report decode | RSL | 7.87 | 8.02 | 8.12 | 9.25 | 12.91 | 0 | 19 | 289.1 | 6.4 |
| Report decode | RSL deny | 8.26 | 8.49 | 8.57 | 10.83 | 14.16 | 0 | 32 | 275.3 | 6.4 |
| Report decode | gSOAP | 10.87 | 11.06 | 11.24 | 11.85 | 15.86 | 0 | 10 | 209.3 | 10.7 |
| Report decode | .NET | 8.19 | 29.20 | 31.22 | 32.85 | 35.61 | 2,391 | 2,782 | 277.9 | 87.1 |
| Report encode | RSL | 3.61 | 3.70 | 3.72 | 3.86 | 4.18 | 0 | 0 | 629.6 | 8.7 |
| Report encode | gSOAP | 5.87 | 6.06 | 6.23 | 9.53 | 10.76 | 0 | 60 | 387.8 | 15.3 |
| Report encode | .NET | 7.34 | 10.21 | 11.80 | 12.93 | 15.84 | 1 | 1,424 | 309.9 | 158.0 |
| Report ID scan | RSL | 4.64 | 4.77 | 4.79 | 4.97 | 6.62 | 0 | 4 | 490.5 | 4.6 |
| Report ID scan | .NET | 4.77 | 4.96 | 5.21 | 7.04 | 10.31 | 2 | 36 | 477.1 | 57.7 |

The SOAP input was 2,011,914 bytes with 12,000 devices. Compact output
was 1,639,907 bytes. The 20,000-reading report used 2,385,417 bytes in
both directions. `RSL deny` rejects unknown elements and attributes.
Its median decode cost was 2.9% higher for SOAP and 5.0% for the report.
For a closed protocol, that is a small price to avoid silently dropping
unrecognized data.

### Which slow calls matter

* **RSL.** One of 70,000 calls reached twice its case median.
  SOAP write number 909 in round four took 5.79 ms. Adjacent calls took 2.87
  and 2.86 ms. That process recorded no major faults or busy ticks on
  its sibling CPU. The cause is unknown. Across the seven cases, 99
  calls took at least 1 ms over median. Of the 33 default SOAP reads
  over that threshold, 29 came in round three, with ten in a row.
* **gSOAP.** Two of 40,000 calls reached twice median. Both were SOAP
  writes, in a run of 87 consecutive calls at least 1 ms over median
  during round three. That run accounted for every such SOAP write.
  gSOAP had fewer +1 ms delays than RSL on both default typed reads.
* **.NET.** All 2,391 report reads at least twice median overlapped a
  collection, with 478–479 such reads per process. They used **47.0%**
  of the measured report read time. The mean was 11.98 ms against a
  median of 8.19 ms. Dividing the total bytes by summed call durations
  gave 190 MiB/s for .NET, 211 for gSOAP and 291 for RSL. This reverses
  the median ordering of gSOAP and .NET.
* Of the 775 .NET SOAP reads reaching twice median, 773 overlapped a
  collection. These 775 reads consumed 16.4% of SOAP read time.
* On tiered .NET, SOAP reads 1,666–1,668 in round three took 32.53,
  32.69 and 47.18 ms. No collection was recorded on the first two. The
  third had 17.79 ms of reported pauses. There were no major faults in
  this process. These counters do not explain the whole delay.

On .NET the median thread allocations
for large SOAP reads and writes were 2,696,456 and 8,788,680 bytes. The
report equivalents were 4,391,032 and 9,756,304. Only .NET supplied
allocation counters. RSS includes runtime, input, setup, allocator and
sample storage. No worker in this 80-process run reported a major page fault.

### What the .NET control changed

With [tiered compilation](https://learn.microsoft.com/en-us/dotnet/core/runtime-config/compilation#tiered-compilation)
on, the first control at `0365e5e7` used only the normal count of warmups.
The pooled first and last quarter medians for report reads went from
21.76 to 8.17 ms. SOAP reads went from 24.23 to 7.32 ms. The largest
report delay occurred between calls 43 and 46 in every process. The
worst took 95.62 ms, with 17.02 ms of reported pauses.

Adding a five-second minimum at `2c7b1466` still left SOAP reads moving
from 13.25 to 6.22 ms between quarters. For a single process the change
was 15.72 to 6.35 ms. These runs measure a transition. Compare them with
the 15-second floor above before extrapolating to a long-lived worker.
With the 15-second floor, the first and last quarter medians differed by
at most 2.6% in all 25 large .NET processes. This check still allows for
isolated stalls.

The main run disabled tiering. There, large report and SOAP reads had
medians of 19.02 and 16.02 ms. Both settings used a single logical CPU.

## RSL tail check

A separate repeat measured **10,000 calls per case**, after warmup.
Times are in milliseconds. The last two columns count calls reaching
twice their case median or exceeding that median by at least 1 ms.
Ten observations lie above the p99.9 rank in each row.

| Case | Median | p99 | p99.9 | Max | ≥2× | +1 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Report decode | 7.59 | 8.08 | 8.21 | 11.00 | 0 | 4 |
| Report decode (deny) | 8.04 | 9.32 | 12.28 | 15.36 | 0 | 148 |
| Report encode | 3.56 | 3.75 | 4.12 | 6.43 | 0 | 5 |
| Report ID scan | 4.56 | 4.83 | 7.15 | 8.26 | 0 | 29 |
| SOAP decode | 5.84 | 6.37 | 10.20 | 11.00 | 0 | 53 |
| SOAP decode (deny) | 6.02 | 6.68 | 7.87 | 10.16 | 0 | 28 |
| SOAP encode | 2.82 | 3.05 | 3.89 | 5.01 | 0 | 12 |

Across this earlier run at `2c7b1466` (70,000 calls), no RSL call doubled its median.
There were 279 calls at least 1 ms over median, 241 in the first round.
The closed report accounted for 148, including 132 in round one. Compare
the shorter main run, with no +1 ms delays across 8,000 large RSL calls
including tree builds. Keep these runs separate. Tail counts vary by
process, and a maximum is an observation, never a deadline guarantee.

## Small and medium documents

Median / p99 in **µs**. The main comparison supplied RSL and gSOAP.
A separate run supplied tiered .NET with the 15-second minimum warmup.
Each one-row cell covers 50,000 calls and each 1,024-row cell covers
5,000. Compare microseconds as well as ratios.

| Operation | Rows | RSL | gSOAP | .NET |
| --- | ---: | ---: | ---: | ---: |
| SOAP decode | 1 | 0.981 / 1.092 | 7.691 / 10.876 | 2.404 / 3.155 |
| SOAP encode | 1 | 0.461 / 0.521 | 4.436 / 4.566 | 0.942 / 1.312 |
| Report decode | 1 | 0.541 / 0.610 | 7.462 / 7.982 | 1.652 / 1.953 |
| Report encode | 1 | 0.341 / 0.411 | 4.237 / 8.332 | 0.651 / 0.942 |
| Report ID scan | 1 | 0.301 / 0.351 | — | 0.611 / 0.951 |
| SOAP decode | 1,024 | 499 / 530 | 677 / 698 | 521 / 741 |
| SOAP encode | 1,024 | 246 / 264 | 383 / 407 | 395 / 859 |
| Report decode | 1,024 | 406 / 449 | 526 / 580 | 402 / 632 |
| Report encode | 1,024 | 181 / 200 | 319 / 343 | 250 / 496 |
| Report ID scan | 1,024 | 239 / 249 | — | 236 / 262 |

At 1,024 readings, tiered .NET had slightly lower report read and ID scan
medians. The gaps were under 2%, smaller than the spread between processes.
RSL had the lower p99 for both. At that size, all 312 .NET SOAP writes
taking at least twice median overlapped a collection.

Across both RSL policies and all main-run operations, four of 40,000
medium calls and 302 of 400,000 one-row calls took at least twice
median. None added a millisecond. The longest one-row call took 25.97 µs.
A report write took 59.8× its 341 ns median, or 20.39 µs. gSOAP's worst
one-row spike was a 301.62 µs SOAP write against a 4.44 µs median.
Use both a ratio and an absolute delay on small inputs.

## Vary the XML while holding device count fixed

Each cell reports **median / p99 in µs** over 5,000 calls. The first five
inputs represent the same 1,024 devices. The remaining four inputs have
the same total length, with different text in the model fields.

| SOAP operation | Bytes | RSL | gSOAP | .NET fixed | .NET tiered |
| --- | ---: | ---: | ---: | ---: | ---: |
| Read indented | 169,434 | 498 / 521 | 677 / 691 | 1,336 / 1,509 | 518 / 765 |
| Read compact | 137,683 | 427 / 819 | 587 / 619 | 1,090 / 1,284 | 425 / 583 |
| Read local-prefix | 205,239 | 539 / 587 | 797 / 851 | 1,664 / 1,870 | 673 / 883 |
| Read cdata | 177,626 | 611 / 657 | 652 / 697 | 1,414 / 1,775 | 564 / 790 |
| Read references | 218,586 | 563 / 605 | 743 / 803 | 2,255 / 2,454 | 1,007 / 1,234 |
| Read plain | 333,274 | 655 / 686 | 1,394 / 1,485 | 2,184 / 2,623 | 674 / 866 |
| Read unicode | 333,274 | 709 / 753 | 1,064 / 1,145 | 1,676 / 1,922 | 633 / 816 |
| Read dense | 333,274 | 658 / 679 | 950 / 1,012 | 1,881 / 2,109 | 810 / 1,009 |
| Read skewed | 333,274 | 563 / 605 | 1,613 / 1,753 | 2,242 / 2,708 | 677 / 1,016 |
| Write plain | 301,523 | 275 / 294 | 678 / 999 | 1,725 / 2,366 | 566 / 1,122 |
| Write unicode | 301,523 | 272 / 292 | 683 / 742 | 1,253 / 2,049 | 711 / 1,231 |
| Write dense | 301,523 | 275 / 307 | 704 / 769 | 1,089 / 1,691 | 541 / 1,105 |
| Write skewed | 301,523 | 245 / 264 | 645 / 698 | 1,712 / 2,661 | 503 / 2,527 |

The fixed .NET column disables tiered compilation. The tiered column
uses the 15-second minimum. Tiered .NET had lower median times for mixed
CDATA and Unicode. RSL had lower p99 on both. Numeric references and
repeated namespace declarations favored RSL. The 2 µs gap between
compact medians is smaller than the variation between processes.

At identical output lengths, tiered .NET wrote a single long field faster
at the median than evenly spread ASCII. But 258 of 5,000 writes reached
twice median, including 55 at least five times median. Only 18 of the
258 overlapped a collection. The longest took 5.53 ms. The doubled
calls occurred in every process and consumed 15.7% of measured time.
The RSL maximum on that same output was 424 µs.

The fastest RSL read by median, compact XML, had a worse p99 than gSOAP
(819 vs 619 µs). Round four had a median of 794 µs. The others ranged from
404 to 440 µs. The sibling logical CPU was busy for 55% of that process,
versus zero recorded busy ticks in the other four. The two calls at
least twice median on compact XML were the only such calls for default
RSL in this experiment.

Two controls tested how the host affected the results.

* **SMT.** Keep the compact decoder on CPU 10 and rotate three conditions.
  Over 5,000 calls each, the median was 426 µs with no added load, 424 µs
  with another decoder on CPU 25, and 696 µs sharing a physical core with
  the decoder on CPU 42. That 64% penalty makes sharing a plausible
  contributor. The counters cannot explain an individual delay.
* **Allocator.** Alternate five pairs of processes per payload on glibc
  2.44, 1,500 warmups and 1,000 calls each. With
  `GLIBC_TUNABLES=glibc.malloc.trim_threshold=1048576` the ASCII read median
  fell from 668 to 617 µs and median process minor faults fell from 65,237
  to 345. Putting the same bytes in one field moved the median from 587 to
  630 µs and faults from 305 to 102,806. No major faults occurred.
  [Minor faults](https://man7.org/linux/man-pages/man2/getrusage.2.html)
  need no disk I/O. The [glibc threshold](https://sourceware.org/glibc/manual/latest/html_node/Memory-Allocation-Tunables.html)
  changes allocator behavior for the whole process. Keep the defaults unless
  the application's own input mix justifies changing them.

### Separate CPU work from scheduling delays

A separate optimized Rust build wrapped the 12,000-device SOAP write in
a wall clock and a [thread CPU clock](https://man7.org/linux/man-pages/man3/clock_gettime.3.html).
It checked the original input hash and exact output. Each of five rounds
rotated three conditions. Each condition used 125 warmups and 2,000
measurements in a fresh process. Times are in milliseconds, including
two additional clock reads. A competing encoder ran throughout the two
contended cases. Its calls are excluded.

| Encoder running on CPU 10 | Wall median | Wall p99 | Wall max | Thread median | Thread p99 | Median wall minus thread |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| No added work | 2.79 | 2.85 | 8.46 | 2.77 | 2.83 | 0.016 |
| Another encoder on sibling CPU 42 | 5.24 | 5.29 | 5.52 | 5.21 | 5.23 | 0.030 |
| Another encoder on CPU 10 | 5.60 | 8.46 | 20.98 | 2.76 | 2.83 | 2.839 |

On the sibling, both clocks rose. Sharing the same logical CPU mostly
increased elapsed time outside thread CPU accounting. Even with no added
load, three of 10,000 calls reached twice median. They took 8.46, 7.04
and 6.09 ms of wall time while consuming 2.84, 2.94 and 2.93 ms of thread
CPU respectively. The largest gap was 5.62 ms. This diagnostic cannot
assign a cause to the original write in round four.

### Where to investigate the read gaps

In a separate optimized Rust build, the same 1,024-device model ran
through [both entry points](../../src/reader.rs). Each cell gives the
median in µs from five fresh processes, 1,500 warmups and 1,000 measured
calls per process. The last column times only `str::from_utf8`. It omits XML parsing.

| Input | Bytes | `from_slice` | `from_str` | UTF-8 check alone |
| --- | ---: | ---: | ---: | ---: |
| Indented | 169,434 | 529 | 523 | 2.8 |
| Compact | 137,683 | 428 | 423 | 2.3 |
| Mixed text and CDATA | 177,626 | 671 | 670 | 2.9 |
| One CDATA section per field | 177,626 | 589 | 585 | 2.9 |
| Additional ASCII | 333,274 | 684 | 671 | 5.5 |
| Additional Unicode | 333,274 | 749 | 681 | 68.2 |

When a transport already supplies `&str`, pass it directly. The 68 µs
difference on Unicode nearly matches a standalone UTF-8 check. Doing the
conversion solely to call `from_str` still pays for it. Both entry points
retain XML character and structure checks.

The CDATA pair has the same byte length and decoded values. Wrapping only
the ampersand in CDATA instead of the entire model name increased the
byte-path median by 82 µs. Investigate [joining scalar events](../../src/decode.rs)
and the extra delimiters together. The two measurements do not separate
allocation cost from tokenization.

## Additional peers

Large-document medians in milliseconds. Dashes denote operations outside
the adapter's scope. The scan sums unqualified IDs through EOF. The tree
case builds and releases an index or tree without timed traversal.

| Adapter | Report decode | Report encode | SOAP decode | Report ID scan | Report tree |
| --- | ---: | ---: | ---: | ---: | ---: |
| RSL | 7.82 | 3.62 | 5.67 | 4.73 | 5.29 |
| Go | 55.97 | 12.01 | 41.05 | 35.44 | — |
| JAXB | 15.59 | 7.59 | 12.88 | — | — |
| StAX | — | — | — | 9.55 | — |
| Expat | — | — | — | 11.75 | — |
| libxml2 SAX2 | — | — | — | 5.89 | — |
| libxml2 reader | — | — | — | 12.75 | — |
| libxml2 DOM | — | — | — | — | 24.97 |
| pugixml | — | — | — | — | 5.48 |

For small trees pugixml was faster. Its one-row and 1,024-row medians
were 130 ns and 239 µs, versus 370 ns and 276 µs for RSL. At 20,000
rows the medians were within 4%. The tree builders provide different
ownership, validation and namespace behavior. Compare typed results
when the caller needs an owned protocol message.

## What we learned from the first run

The initial run at `2955a771` recorded five fresh processes per case, with
500 warmups for one row, 60 for 1,024 and 20 for larger inputs. It exposed
a measurement problem that a percentile alone would have missed.

* For one-row JAXB report and SOAP reads, **all ten processes** hit their
  longest call at measured sample 4,876. Report p99 was 32.5 µs while the
  maximum was **2.011 seconds**. With `-Xbatch` a diagnostic repeat logged
  38 JIT compilation entries and no GC entries during the approximate
  1.916-second report delay. A separate uninstrumented run with background
  compilation had a 6.45 ms peak and a 16.33 µs median. Both short-warmup
  runs still mixed runtime startup and steady work.
* Keeping synchronous compilation and increasing warmup to 30,000 reduced
  the single repeat's maximum to 32.9 µs for report reads and 23.7 µs for
  SOAP reads. Report p99 was 2.76 µs. A 20,000-warmup .NET diagnostic also
  reduced one-row report read p99 from 9.08 µs in the first short-warmup
  process to 3.05 µs. With 30,000 warmups the main run's worst one-row
  JAXB report and SOAP reads took 34.09 and 26.73 µs across five processes.
  Measure startup separately for short-lived clients.
* On the 20,000-row report, the first RSL closed-model process had a
  13.09 ms median. The next four were 7.74–8.12 ms. The input was identical.
  The initial run had no sibling CPU accounting, so the cause is unknown.
  The new process counters help identify noisy runs. They cannot assign
  a cause to an individual slow call.
* All 52 of 1,000 .NET report reads at least twice their median overlapped
  collections. The worst took 44.41 ms with a 22.40 ms pause delta.
  Increasing warmup does not remove ordinary garbage collection.

All observations, including the stalls above, contributed to the initial
statistics. The longer-warmup run is a separate experiment.

## What still belongs in a SOAP driver

The [44 binding probes](fixtures.py) check acceptance and the resulting
values. The [W3C subset](README.md#add-coverage-independently) compares
XML acceptance only. Both RSL parsers and Expat agreed with all 265
selected cases. Of those, 68 were well-formed inputs labeled `invalid`
in the catalog and 197 were malformed. The selection excludes DTDs, alternate encodings
and external entities. It cannot certify general XML conformance.

| Need | What worked here | Additional work |
| --- | --- | --- |
| A client from an existing service contract | A [gSOAP](https://www.genivia.com/doc/guide/html/index.html) client generated from a local WSDL accepted both RSL and .NET replies. | RSL derives a codec from a Rust model. It does not import WSDL or generate operation proxies. The [.NET WCF utility](https://learn.microsoft.com/en-us/dotnet/core/additional-tools/dotnet-svcutil-guide) is separate from XmlSerializer. |
| A strict service contract | RSL checks required fields, namespace URIs, value ranges and duplicate scalar occurrences. The closed decoder also rejects unmodeled content. | All four bindings accepted reordered serial and boolean fields. The separate [.NET XSD check](https://learn.microsoft.com/en-us/dotnet/api/system.xml.schema.extensions.validate?view=net-10.0) caught this. Enforce sequence, facets and cross-field constraints separately. |
| A usable SOAP reply | A wrapped choice distinguished the response from a fault. The generated WSDL client checked fault code and reason. | Use the [SOAP 1.2 receiver](../../../../protocols/application/soap/README.md) for targeted headers and fault dispatch before committing application results. The [reply benchmarks](../../../../protocols/application/soap/BENCHMARKS.md) measure this layer separately. Check action, fault subcodes and required languages against the service. |
| Binary attachments | The Rust codec supports inline base64. | Multipart MTOM/XOP needs MIME framing and content ID resolution. [gSOAP](https://www.genivia.com/doc/guide/html/index.html) and [WCF](https://learn.microsoft.com/en-us/dotnet/framework/wcf/samples/mtom-encoding) have separate attachment facilities. Neither was timed. |
| Transport and message policy | The Rust crate has blocking, asynchronous and incremental adapters. | HTTP action and media type, WS-Addressing, canonicalization and signature handling are outside this XML codec. The timings cannot predict network latency or signed-message throughput. |

### Cases to keep in driver tests

* Change a prefix without changing its URI. Then rebind only the device and
  inject a foreign attribute with the same local name. Verify the typed values
  as well as the return status.
* Send a fault alone and next to a valid device. With the list-only model,
  default RSL and .NET projected an empty body for the first and kept the
  device for the second. Both also dropped an unknown mandatory header.
  The closed decoder rejected all three. Use a modeled choice and check the
  [roles and mandatory blocks](https://www.w3.org/TR/soap12-part1/#procsoapmsgs).
  The XSD check accepted the device under that header, as it should.
* Make a required ID absent, qualified or duplicated. With this .NET model
  a missing or qualified ID became zero. A duplicated scalar or body was
  accepted. RSL rejected those inputs. Default RSL, gSOAP and .NET read an
  explicit nil on the required model name as an empty string. Use
  `Option<Nullable<T>>` if absence, nil and a value must be distinct.
* Try `+100000` as an unsigned serial. RSL and gSOAP normalized it to
  `100000`. Both the .NET binding and its separate schema validator rejected
  the signed spelling. [Send digits only for interoperability](README.md#distinguish-xml-acceptance-from-a-valid-reply).
* Reject malformed bytes independently of the binding. RSL and .NET rejected
  the invalid UTF-8, malformed comment and duplicate expanded attribute.
  The gSOAP 2.8.142 bulk binding accepted these inputs even in strict tree
  mode. Observations describe the tested entry point, version and flags.
* In addition to the in-memory probes, exercise the driver with a role
  targeted at another node, nested fault subcodes with rebound prefixes,
  mixed success and fault bodies, missing or repeated attachment IDs, and
  transport failure after provisional records. Check which records, if any,
  the application committed.
