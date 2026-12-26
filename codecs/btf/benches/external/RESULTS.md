# Standalone BTF reader comparison

2026-12-26. Keep the borrowed reader for RSL's offline layout work. In these
runs it took the least time to parse a kernel and resolve the field table.
The cached Rust peer answered missing-name probes faster. Native libbpf found
the first definition of a repeated name. Requiring uniqueness changes that result.

## Correctness

Across seven raw kernel snapshots all three peers agreed on 1,453,452
non-void records by count, 194,270 aggregate definitions, 1,861,409 direct
members, 14,651 enums and 140,807 constants. The [comparison](README.md)
checks individual rows, including IDs and declaration order. It does not
compare the semantics of every other BTF kind.

| Input | Bytes | Types | Direct members | `tty_struct.index` |
| --- | ---: | ---: | ---: | --- |
| CentOS 7 x86-64, 3.10.0-1062.1.1 | 30,843,288 | 669,041 | 1,424,723 | Ambiguous, 50 definitions |
| Debian 10 arm64, 4.19.0-17 | 3,424,545 | 81,485 | 46,556 | 32 bytes |
| Fedora 31 x86-64, 5.3.7-301 | 4,177,894 | 98,173 | 58,523 | 32 bytes |
| Ubuntu 20.04 arm64, 5.11.0-1009-aws | 5,517,031 | 121,715 | 71,496 | 32 bytes |
| Fedora 45 x86-64, 7.3.6-300 | 7,030,257 | 160,963 | 86,676 | 4 bytes |
| Fedora 45 x86-64, 7.3.8-300 | 7,033,453 | 161,021 | 86,715 | 4 bytes |
| Fedora 45 x86-64, 7.3.9-300 | 7,034,821 | 161,054 | 86,720 | 4 bytes |

All 50 CentOS definitions were 744 bytes with 46 members. Choosing by size
would leave the same ambiguity. The three peers agreed on the 56 individual
byte offsets for each of the four timed snapshots. Other kernels were used
only for traversal and inspection. Clang's little- and big-endian fixtures
also agreed, including explicit bitfields and signed and unsigned constants.

The legacy integer fixture records bit position 8 and no explicit width.
All three peers reported that declaration. RSL also reported effective bit
position 16 and width 3, independently checked in the Rust tests.

For both header lengths the three readers agreed at 65,535 enumerators.
At 65,536, RSL matched every generated value and the following struct.
`btf-rs` 2.0.1 returned `Unsupported BTF type 0` and libbpf 1.7.0 returned
`EINVAL`. This is a format-version distinction. The [v7.3 kernel header](https://github.com/torvalds/linux/blob/v7.3/include/uapi/linux/btf.h)
uses 24 count bits. The [libbpf v1.7.0 header](https://github.com/libbpf/libbpf/blob/v1.7.0/include/uapi/linux/btf.h)
and [btf-rs 2.0.1 decoder](https://docs.rs/crate/btf-rs/2.0.1/source/src/cbtf.rs)
use 16. None of the seven snapshots required a count that large.

## Measurements

AMD Ryzen Threadripper 7970X, x86-64 Fedora 45, Linux 7.3.8, glibc 2.44,
logical CPU 5, performance governor. Rust 1.100.0 release builds, GCC 16.2.1
`-O3`, Clang 23.1.6 fixtures, `btf-rs` 2.0.1 cached byte constructor and
Fedora `libbpf-1.7.0-2.fc45`. The arm64 label identifies input data.
Every executable ran on the same x86-64 host.

Six rounds of 11 samples per operation, rotating reader order each round.
These are medians of warm in-memory runs. Brackets show the middle 50% for
7.3.8. Input reads, field grouping and output were outside the timers.
Construction and destruction are separate. The implementations differ in
validation scope, ownership, indexing and name resolution.

| 7.3.8 operation | RSL | libbpf | btf-rs |
| --- | ---: | ---: | ---: |
| Parse, ms | 2.18 [1.93–2.41] | 5.00 [3.83–5.78] | 50.34 [46.73–55.89] |
| Drop | 131 ns [63–198] | 867 ns [428–1,269] | 16.81 ms [15.65–19.58] |
| Resolve `tty_struct`, ns | 55.7 [55.4–69.4] | 89.0 [75.6–128.5] | 79.9 [78.9–82.4] |
| Missing name, ns | 52.6 [52.2–61.8] | 96.8 [74.3–119.5] | 25.8 [25.4–39.9] |
| Duplicate `console`, ns | 49.8 [49.3–55.4] | 77.4 [75.1–123.0] | 117.6 [105.9–138.2] |
| `index` on resolved struct, ns | 65.3 [64.6–66.1] | 204.2 [180.2–225.8] | 1,310.8 [1,296.6–1,439.7] |
| Resolve struct and field, ns | 128.9 [127.9–131.0] | 259.3 [252.4–340.2] | 1,402.9 [1,390.3–1,824.0] |
| 56 fields in 17 structs, µs | 10.18 [10.11–10.35] | 32.40 [28.42–34.26] | 242.15 [207.05–266.49] |

The duplicate row times different answers. Both Rust paths reject ambiguity.
[Native libbpf](https://github.com/libbpf/libbpf/blob/v1.7.0/src/btf.c)
returns one match. The table uses only unique owners. The `btf-rs` adapter
retains each selected struct while resolving its fields. Its public API
returns owned names and cloned types. No peer gets a precomputed field map.

| Snapshot | Parse ms, RSL / libbpf / btf-rs | Table µs, RSL / libbpf / btf-rs |
| --- | ---: | ---: |
| 5.11 arm64 | 1.86 / 3.15 / 56.56 | 8.68 / 122.38 / 219.39 |
| 7.3.6 | 1.90 / 3.87 / 54.33 | 10.21 / 27.25 / 217.00 |
| 7.3.8 | 2.18 / 5.00 / 50.34 | 10.18 / 32.40 / 242.15 |
| 7.3.9 | 1.86 / 3.95 / 46.72 | 10.24 / 27.39 / 210.93 |

All three 7.3 inputs have sorted type names. The 5.11 input does not.
libbpf can binary-search sorted names. Its missing-name median on 5.11 was
272 µs. Kernel versions also differ in size, type mix and member order, so
this comparison alone cannot isolate the cost of sorting.

## Memory and indexing

On 7.3.8, added resident anonymous memory after the first parse was 696 KiB
for RSL, 7,668 KiB for libbpf and 44,560 KiB for `btf-rs`. The common input
buffer was already resident. RSL needs that buffer for the reader's lifetime.
Its 7,033,453 input bytes plus 717,824 bytes of index capacity total 7.39 MiB
before allocator overhead. An owning reader can release the original buffer.
The incremental measurement overstates RSL's advantage for such a caller.

In a separate six-round, 78-sample comparison on 7.3.8, the first prototype
scanned definition names over an ID directory. The final implementation adds
a sorted array of prefix keys and IDs, verifies full names and specializes
record validation by kind. Its median table time fell from 3.225 ms
[3.130–3.255] to 10.12 µs [9.66–10.18]. Median construction was 1.814 ms
[1.805–1.827] and 1.850 ms [1.833–1.889], respectively. This measures the
combined changes. A prefix collision can still require a linear candidate scan.

Growing large indexes by 20% instead of doubling reduced retained capacity
from 1,114,112 to 717,824 bytes on each 7.3 snapshot and from 4,718,592 to
3,182,176 bytes on CentOS. On 5.11 capacity rose from 589,824 to 609,112 bytes.
The isolated growth change moved median parsing on 7.3.8 from 1.843 ms
[1.819–1.883] to 1.850 ms [1.833–1.889].

## Inputs

The first four snapshots come from [BTFHub Archive at 39d06418](https://github.com/aquasecurity/btfhub-archive/tree/39d06418ebdf3cd3cc80267d2efe68bb227092c2).
The Fedora 45 inputs came from the running kernel's sysfs export (7.3.8)
and the `.BTF` sections of the installed kernel images (7.3.6 and 7.3.9).
Hashes below are SHA-256 of raw standalone sections in the order above.

```text
3.10     624f7c98e264521ead3ec00950379dd6865792fb5fd3acd5276cef623a07e1ba
4.19     748758851667a9b24fca264e6d5370bce55ea8d59301855b2d62a09c57ddf621
5.3.7    32be42505a3332ae4982dc3e37ffb09c4bb160d0867caf80f26ed4c0d586fc83
5.11     e7935e3be2e35e98f087de142254d266aa3eb4ba4a72e0c085a4679756a3c5b3
7.3.6    410758cd57f07573d8b7fe868a11b3dd0461bfeb455290b2ee59c87ccfd02981
7.3.8    8ee78a2802b6a34c917fd595578aecb1b26feca2a982cbcf17d730272a436819
7.3.9    52f26493a9f8971e0408a80efba17687b37ed718a0f35765ed763554f43d84f5
```
