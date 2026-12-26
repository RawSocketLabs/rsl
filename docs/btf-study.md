# BTF layout reader study

```rust,ignore
let btf = Btf::parse(bytes)?;
let tty = btf.unique_struct("tty_struct")?;
let index = tty.member("index")?.byte_offset()?;
let size = tty.size_bytes();
```

## Prototype lookup

On 2026-12-26 we chose to resolve the struct once. `unique_struct` distinguishes a
missing name from multiple definitions before any field lookup. The size and all
members then come from the same definition. `member` preserves the bit layout until
the caller explicitly requests a byte offset.

## Prototype results

Keep the [borrowed reader](../codecs/btf/README.md) as an unpublished RSL codec.
It meets the layout requirements without a native library, a standard library
or a copy of the input. Keep Aya for existing loading work. These measurements
cover standalone BPF Type Format (BTF) data and provide no evidence for
replacing a loader or implementing CO-RE.

The [comparison](../codecs/btf/benches/external/RESULTS.md) found agreement on
1,861,409 direct member declarations across seven kernel snapshots. On Linux
7.3.8 the 56-field table took a median of 10.18 µs with RSL, 32.40 µs with
libbpf and 242.15 µs with btf-rs. The latter answered missing-name probes
fastest. RSL retained 717,824 bytes of index capacity in addition to the input.
If an application already owns an equivalent parsed representation, the cost
of parsing twice still matters.

The reader indexes local IDs and named definitions without assuming sorted
input. It uses endian-aware four-byte reads directly from checked slices.
The bit positions are metadata carried by those words. A bitstream cursor or
generated codec would add machinery without eliminating the ID and string
directories. The 32 MiB input cap accommodates one 30.8 MB offline archive.
It is independent of the kernel's limit for loading BTF.

## What a caller needs

A consumer with a table of expected fields needs an unambiguous answer or a reason it
cannot use the field. An inspector also needs to see every candidate when a name repeats.
Both can use the same immutable input. A type ID identifies a record within that input.
Return candidate handles that carry their source and resolve through that source. Two
live inputs can share a Rust lifetime and assign the same numeric ID to different types.

| Same query | Resolve a struct once | Query by name |
| --- | --- | --- |
| Two fields | `tty.member("index")?` and `tty.member("link")?` | Two calls to `btf.member_offset(name, field)?` |
| Repeated name | Inspect candidates and select a handle, or fail at `unique_struct` | Fail each direct query, then use a separate inspection path |
| Bitfield | Read the bit position and width. A byte request fails. | Return a typed error. A separate query must expose the bit layout. |

Callers can return owned sizes and offsets to keep the borrow local. Direct lookup
is compact for tables of independent fields. Keep that shorthand in the application
until more than one caller needs it.

## What the data requires

On one x86-64 Linux 7.3.8 snapshot, a scan of the raw type section and an independent
libbpf 1.7.0 traversal agreed on the duplicate-name and explicit bitfield counts.
The input was 7,033,453 bytes, SHA-256
`8ee78a2802b6a34c917fd595578aecb1b26feca2a982cbcf17d730272a436819`.
The following are observations about this input, not Linux-wide rates.

| Observation | Consequence |
| --- | --- |
| 161,021 non-void records. Header length 32 bytes, layout section 80 bytes. | Follow the declared header length. A fixed 24-byte start would misread the first record. |
| 12,186 distinct nonempty struct names. 29 names repeated, 21 with differing sizes. | Keep every ID. `console` alone names both a 280-byte and a 40-byte definition. Equal size would still be insufficient evidence of identity. |
| 86,715 struct and union members. 3,317 with explicit width, 2,252 starting between bytes. | 1,065 explicit bitfields start on a byte boundary. Testing alignment alone would accept them. |
| Five consumer tables covered 56 fields in 17 structs. Each field resolved uniquely. 51 fields were direct, three passed through one anonymous aggregate and two through two. | Support anonymous paths from the first slice. This excludes dynamic queries and other kernels. |

To repeat the census, enumerate non-void IDs once. Group named struct definitions by
their exact name bytes, excluding forward declarations. Count the groups with multiple
IDs, then those with multiple sizes. Across all struct and union declarations count each
member once, without expanding anonymous paths. Count explicit widths only when the
kind flag is set. Intersect that set with offsets divisible by eight. For the separate
query check, count all matching paths before projecting any to byte offsets.
The tables' `struct.member` pairs, each followed by LF in declaration order, had
SHA-256 `f4c8e7b736b0b5b40aac02b766794249328e163366a911862ea4bb80c215cce0`.

## Smallest useful boundary

- Accept a complete raw, standalone BTF section as borrowed bytes. Keep filesystem reads,
  ELF extraction, module base selection, program loading and application defaults outside.
  Target safe Rust with `no_std + alloc`. Evaluate the workspace's `bnb` codec for the
  fixed fields while keeping type IDs and reference traversal in the reader.
- Compare a scan with a compact record-offset index. One `u32` per non-void ID costs
  644,084 bytes here before capacity, names or allocator overhead. This is arithmetic,
  not a measured allocation. Revisit a name index after timing repeated queries.
- Parse the header and record boundaries before resolving references. Detect byte order
  from magic. Check version, flags, header extent, section spans and overlap, and the
  declared record sizes with checked arithmetic. Describe support explicitly for the
  original header and the v7.3 layout extension. Read the 24-bit count for that UAPI.
  Reject unsupported encodings distinctly. Never guess an unknown record's stride.
- Account for every kind in the selected format profile when walking records, even for
  a query that only needs a struct. Keep ID zero for void. Distinguish the empty name
  from an invalid string offset or a missing terminator. Avoid copying every name.
- Start with named struct lookup, size, member layout through unnamed structs and unions,
  and enumeration of named enum values with their signedness. Preserve member type ID,
  bit position and width. Handle both legacy integer bitfields and explicit widths.
  Accumulate checked offsets in bits. Reject bitfields and unaligned positions at the
  ordinary byte-offset accessor. Neither a byte offset nor a layout proves safe access.
- Distinguish missing, ambiguous, malformed, unsupported and over-budget results. Set
  limits on input bytes, allocated index space and traversal work. Walk anonymous edges
  iteratively with a path guard, including a bound on total visited edges. A pointer
  back to a containing type is legal and does not promote its members. A truncated
  search cannot establish uniqueness. Report where a malformed record was found.

## Build or reuse

| Option | What it buys | Cost and decision test |
| --- | --- | --- |
| Ask Aya for read-only accessors | An existing Aya caller could use its parsed model. | In [aya-obj 0.3.0](https://docs.rs/aya-obj/0.3.0/src/aya_obj/btf/btf.rs.html) type-by-ID access and [member storage](https://docs.rs/aya-obj/0.3.0/src/aya_obj/btf/types.rs.html) are crate-private. Prefer upstream access if eliminating repeat parsing is the only goal. |
| Adapt an existing Rust reader | [btf-rs 2.0.1](https://docs.rs/btf-rs/2.0.1/btf_rs/struct.Btf.html) exposes byte input, multiple candidate IDs and [member bit layout](https://docs.rs/btf-rs/2.0.1/btf_rs/struct.Member.html). | Its [byte constructor](https://docs.rs/btf-rs/2.0.1/src/btf_rs/btf.rs.html#85-90) uses a standard library cursor and returns an owned object. It remains a separate parse alongside Aya. |
| Own a small standalone reader | Control borrowed storage, validation limits and errors without a native runtime dependency. | RSL maintains format compatibility. Compare against libbpf offline and an existing Rust reader. Stop at an adapter if it meets the same requirements with less maintenance. |

The strongest reuse case is an application that already has a parsed representation.
The [reproduction guide](../codecs/btf/benches/external/README.md) describes the
adapters, their ownership differences and the separate cost of looking up a field
on an already resolved struct.

### What the compiler contributes

A local control read the second field of a two-`u32` struct for little-endian BPF with
optimization and debug info. The Rust type used C layout. All three objects used a 24-byte type header and contained
`.BTF` and `.BTF.ext`. Reading the extension header with `llvm-readelf -x .BTF.ext`
gave the following CO-RE subsection lengths.

| Producer | Bytes | Records |
| --- | ---: | ---: |
| Rust nightly 2026-06-17, bpf-linker 0.13.0 with BTF enabled | 0 | 0 |
| Clang 23.1.6, ordinary C field access | 0 | 0 |
| Same Clang source with `preserve_access_index` on the struct | 28 | 1 |

The last case had a four-byte record-size word, an eight-byte section descriptor and
one 16-byte record. This comparison isolates the annotation in C. It does not establish
a limit for every Rust toolchain. A type reader can report a field's position, but it
cannot infer which instruction needs patching from that position alone. Keep relocation
generation and application separate. See [the Rust compiler discussion](https://github.com/rust-lang/rust/issues/158412)
and [Linux CO-RE relocation records](https://docs.kernel.org/bpf/llvm_reloc.html).

## First prototype and exit criteria

1. On hand-built little- and big-endian fixtures check both header forms, distinct
   same-name structs, anonymous paths with a nonzero parent offset, aligned and
   unaligned bitfields, enum signs, forward references and ordinary pointer recursion.
   Verify that `unique_struct` reports ambiguity even when only one of two definitions
   has the requested field. Check that a byte-aligned bitfield remains inspectable
   through `member` and fails at `byte_offset()`. Check exact bit and byte results
   against independently calculated values. Open two blobs with different definitions
   at ID 1 and follow each handle back to its own definition.
2. Test every truncated prefix of a small fixture, overlapping sections, invalid
   strings and IDs, unknown kinds, cyclic anonymous edges and exhausted budgets.
   Confirm a clean error with no partial answer. Keep a valid record after a skipped
   kind to detect loss of synchronization.
3. Compare IDs, sizes, raw member positions and widths with libbpf on the same bytes.
   Include more than one kernel and a compiler-produced object. Use a synthetic
   high-count record to distinguish a 24-bit count from a 16-bit count.
4. Measure parse cost, memory retained, one query and a repeated table separately.
   Include common misses and ambiguous names. Compare on identical in-memory bytes.
   Adopt an independent crate only for a demonstrated capability, deployment or cost
   difference. No production migration follows from this study alone.

## Reference scope

The study uses [Linux v7.3 UAPI](https://github.com/torvalds/linux/blob/v7.3/include/uapi/linux/btf.h)
for the extended header and count masks. [Linux BTF documentation](https://docs.kernel.org/bpf/btf.html)
§§2.1–2.2.6 and 2.2.19 cover names, IDs, integers, members and enums. The ELF API section covers
the extension header. The local reference copy was labeled 7.4.0. It shows the shorter
header, so the UAPI and actual input matter. Later kinds, split BTF, writing and full
kernel semantic validation remain outside this first profile.
