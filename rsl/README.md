# `rsl` — the RawSocket Labs owned-library facade

A single, feature-gated re-export of the public libraries RSL **owns** — the codec,
accuracy-first transformations, protocol implementations, raw-socket I/O, eBPF, RF parsing, and SDR
bindings, plus DER/X.509/PKI. Depend on `rsl` to consume RSL's own products through one crate with
unified versions.

```toml
[dependencies]
rsl = { git = "https://github.com/RawSocketLabs/rsl", features = ["net"] }
```

```rust
use rsl::codec;        // bnb (bitsandbytes)
use rsl::crypto;       // readable contemporary cryptographic foundations
use rsl::{asn1, x509}; // DER transport and borrowed certificate syntax
use rsl::pki;          // certificate-path and service-identity validation
use rsl::proto::dns;   // owned protocol crate
use rsl::rawsock;      // L2/L3/L4 raw-packet I/O
```

## Deps vs. libraries

The RSL stack is split by concern — **what we own** vs. **what we rent**:

- **`rsl`** (this crate) — the libraries we own, under semantic paths (`rsl::codec`,
  `rsl::crypto`, explicitly opt-in `rsl::crypto_legacy`, `rsl::compression`,
  `rsl::error_correction`, `rsl::asn1`, `rsl::x509`, `rsl::pki`, `rsl::proto`,
  `rsl::rawsock`, `rsl::ebpf`, `rsl::rf`, `rsl::usdr`, `rsl::dsdcc`).
- **[`deps`](../deps/README.md)** — the blessed third-party crates
  (`deps::tokio`, `deps::serde`, …). The version-pinned "rented" half.
- **`rsl-private`** — the private owned libraries (`sdr`), layered on `rsl`.

The two are **orthogonal**: a crate that needs both RSL libraries and blessed externals depends
on both `rsl` and `deps`. That separation is the answer to "what do we own, and what might we
replace?" — and it makes the graduation below a clean, one-move change.

## Namespace map

Owned crates, sourced from this lockstep workspace through `path` + `version` dependencies:

| Path | Backed by | Feature |
|------|-----------|---------|
| `rsl::codec` | `bitsandbytes` (`bnb`) — bit-aware binary codec | `codec` |
| `rsl::crypto` | `crypto` — cryptographic primitives and protection contracts | `crypto` |
| `rsl::crypto_legacy` | `crypto-legacy` — historical/broken primitives; never bundled | `legacy-crypto` |
| `rsl::asn1` | `asn1` — strict ASN.1 DER transport | `pki` |
| `rsl::x509` | `x509` — borrowed certificate syntax | `pki` |
| `rsl::pki` | `pki` — certificate-path and identity validation | `pki` |
| `rsl::compression` | `compression` — stateful compression contracts | `compression` |
| `rsl::error_correction` | `error-correction` — coding and correction reports | `error-correction` |
| `rsl::proto::{ethertype,tcp,udp,dns}` | `ethertype`, `tcp`, `udp`, `dns` protocol crates | `proto` (or `proto-<name>`) |
| `rsl::ebpf` | [`rsl-ebpf`](../observability/ebpf/README.md) with borrowed BTF layouts | `ebpf` |
| `rsl::ebpf::ring::Reader` | Linux ring mappings and readiness | `ebpf-linux` |
| `rsl::ebpf::build` | Build a Rust BPF object in a Cargo build script | `ebpf-build` |
| `rsl::ebpf::bindings` | Generate typed Rust accessors for object symbols and BTF fields | `ebpf-bindings` |
| `rsl::ebpf::image` | Offline eBPF ELF inspection, global bindings and linking | `ebpf-elf` |
| `rsl::ebpf::probe` | Resolve function offsets and USDT markers in application ELFs | `ebpf-elf` |
| `rsl::ebpf::loader` | Native Linux map, program and link handles | `ebpf-loader` |
| `rsl::rawsock` | `rawsock` — L2/L3/L4 raw-packet I/O | `rawsock` |
| `rsl::rf` | `rfus` — RF/sample-rate/scan-target parsing | `rf` |
| `rsl::usdr` | `usdr-ffi` — USDR SDR bindings (FFI, needs C++ toolchain) | `usdr` |
| `rsl::dsdcc` | `rust-dsdcc` — DSDcc digital-voice decoder bindings (FFI, needs C++ toolchain + DSDcc; its license governs distributed linked binaries) | `dsdcc` |

Bundles: `net` (`codec`+`proto`+`rawsock`), `radio` (`rf`), `transforms`
(`crypto`+`compression`+`error-correction`), `pki` (DER+X.509+validation), and `full` (those four
bundles plus portable `ebpf`). Enable `ebpf-linux` or `ebpf-loader` separately for kernel access.
The FFI bindings require explicit `usdr` or `dsdcc` features.

For eBPF, [choose the smallest host feature](../observability/ebpf/README.md#choose-features).
Use `ebpf-loader` for [kernel hooks](../observability/ebpf/guide/hooks.md)
and [application probes](../observability/ebpf/guide/userspace.md),
and `ebpf-build` in build dependencies to compile an embedded object.
Add `ebpf-bindings` there and select `Generator::new("rsl::ebpf")`
to [generate accessors](../observability/ebpf/guide/bindings.md) that
use this facade at runtime.
The [kernel package](../observability/ebpf/guide/first-program.md) depends
directly on `rsl-ebpf` without features so it needs only `core`.

The `legacy-crypto` feature is also excluded from every bundle. Historical algorithms require a
separate, visible opt-in and must never become a negotiation fallback.

**Not here** (by design): the private `libsdr` — it lives in the private
`rsl-private` overlay. Public/private boundary = repo boundary.

## The graduation path (rented → owned)

When RSL writes an owned crate to supersede a blessed external, the pin **moves out of
[`deps`] and the owned crate is added here**, under a semantic path. Consumers switch from
`deps::foo` to `rsl::foo`. Keeping the two crates separate is what makes that replacement
decision legible: `deps` is the standing shortlist of "things we rent"; `rsl` is what we own.

[`deps`]: ../deps/README.md

## Sourcing & caveats

- **Owned crates are workspace dependencies.** Each carries both a local path and a version, so
  development uses one source tree and published consumers retain normal version metadata.
- **One codec.** The facade, ASN.1 transport, and protocol crates resolve the same workspace
  `bitsandbytes` package, so their types unify.
- **`publish = false`.** The facade remains a repository-level convenience; individual owned
  crates carry the publication boundary.
- **FFI features `usdr` and `dsdcc` need a C++ toolchain** and are off by default.

## Verify

```sh
cargo build --features full   # net, radio, transforms, pki and portable ebpf
```
