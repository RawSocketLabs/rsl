# rsl — agent & contributor guide (workspace root)

> `CLAUDE.md` is a symlink to this file. Each top-level crate carries its own `AGENTS.md`
> (+ `CLAUDE.md` symlink) with crate-specific detail; sims, sub-crates and group-covered crates
> (`pki/*`, `devices/` shared chips) inherit their group's or parent's; `bindings/airspy` is covered
> by the FFI section below. This root file holds the
> workspace-wide rules.

**What this is.** The `rsl` monorepo: one Cargo workspace holding the public RawSocket Labs
stack — the codec (`bitsandbytes`), raw-packet I/O (`rawsock`), cryptography (`crypto`),
ASN.1/X.509/PKI (`pki/*`), compression (`compression`), error correction (`error-correction`),
RF value types (`rfus`), audio and video (`media`, `media-cli`, `media-types`, `media-matroska`, `media-isobmff`, `media-mpegts`, `media-wav`, `media-ogg`, `media-flac`, `media-opus`, `media-picture`, `media-png`, `media-jpeg`, `media-h264`, `media-h265`, `media-av1`, `media-vp9`), the protocol crates (`protocols/*`), the facades (`rsl`, `deps`), the
libairspy bindings (`airspy`), and (excluded, FFI) `usdr-ffi`, `rust-dsdcc` and `bladerf`. Crates
are **published independently** (as each is release-enabled) but developed **in lockstep** —
inter-crate deps are `path` + `version`, so there's one `Cargo.lock` and no git-rev pinning.

## Layout

One directory per domain group; each crate's own (or its group's) `AGENTS.md` holds its detail.

| Path | Crate(s) | Notes |
|------|----------|-------|
| `codecs/` | `bitsandbytes` + `bitsandbytes-macros` (`bitsandbytes/{bnb,bnb-macros}`), `btf`, `compression`, `error-correction` | the bit-aware codec, borrowed Linux BTF layouts, compression and redundancy coding (`no_std + alloc`, zero `unsafe`) |
| `crypto/` | `crypto` (`core/`), `crypto-legacy` (`legacy/`), `os-random` (`os-random/`) | accuracy-first primitives (`no_std + alloc`, zero `unsafe`); optional owned AES-NI/PCLMULQDQ instructions in `aes-gcm-accel/` (unsafe isolated there); opt-in historical/broken cryptography, never a default negotiation source; the operating system's random generator as a `crypto::RandomSource` (`no_std`, zero `unsafe` of its own, on `getrandom`; unpublished); `fuzz/` is the group's detached fuzz workspace |
| `pki/` | `asn1`, `x509`, `pki` (`asn1/`, `x509/`, `validation/`) | strict DER transport, certificate syntax and path validation; `no_std + alloc`, zero `unsafe`; `fuzz/` is the group's detached fuzz workspace and `tests/vectors/` its shared fixtures |
| `observability/` | `rsl-ebpf` + `rsl-ebpf-macros` (`ebpf/`, `ebpf-macros/`) | eBPF object and ring contracts, optional BTF, ELF linking, Linux mappings and native loader (MIT, unpublished) |
| `transports/` | `rawsock`, `usb` | L2/L3/L4 raw I/O via `rustix` (rawsock: `#![deny(unsafe_code)]`, one `unsafe` block in `link_addr`); owned USB host access over Linux usbfs (`usb`: `unsafe` in its usbfs, buffer, queue and dispatch modules; unpublished) |
| `types/` | `rfus`, `uri` | plain domain value types, each with its units, parsing and validation; no I/O, hardware or protocol logic, `no_std` where possible. `rfus`: RF frequencies, sample rates and scan targets. `uri`: percent-encoding of form and query data, the kept bytes chosen by the caller (unpublished) |
| `media/` | `media` (`media/`), `media-cli` (`cli/`), `media-types` (`types/`), `media-matroska` (`containers/matroska/`), `media-isobmff` (`containers/isobmff/`), `media-mpegts` (`containers/mpegts/`), `media-wav` (`containers/wav/`), `media-ogg` (`containers/ogg/`), `media-flac` (`codecs/flac/`), `media-opus` (`codecs/opus/`), `media-picture` (`picture/`), `media-png` (`codecs/png/`), `media-jpeg` (`codecs/jpeg/`), `media-h264` (`codecs/h264/`), `media-h265` (`codecs/h265/`), `media-av1` (`codecs/av1/`), `media-vp9` (`codecs/vp9/`) | `media` opens files, describes them and makes new ones from parts of them, converts between FLAC and WAV, makes PNG and JPEG files of pictures in videos, and `media-cli` is the program `rmedia` on it; under it, audio and video packets and track timing as containers store them, and a reader and a copying writer each for Matroska/WebM and MP4/MOV, an MPEG transport packet reader, a WAV reader and writer, an Ogg reader, a FLAC decoder and encoder, an Opus decoder, decoded pictures, encoders and decoders of PNG and JPEG, an H.264 decoder, an H.265 unit reader, an AV1 decoder with inter prediction, film grain and camera tiles, and a VP9 decoder, those without I/O (`no_std + alloc`); zero `unsafe`, unpublished |
| `devices/` | drivers, simulators, oracles, shared chips, `hal` | pure-Rust device drivers, unpublished; see `devices/AGENTS.md` |
| `protocols/<layer>/<proto>` | `ethertype`, `ethernet`, `arp`, `tcp`, `udp`, `ip`, `icmp`, `socks`, `tls`, `dns`, `rtltcp`, `hls`, `http1`, `soap`, `cookie`, `sangfor-atrust-sig`, `sangfor-atrust-wire`, `sangfor-atrust`, `netlink`, `protocol-examples` | dual-use protocol implementations, on `bnb` where the wire format is binary (`soap` uses the XML codec, `hls`, `http1` and `cookie` handle text directly; `sangfor-atrust-sig` is computation with no wire format of its own); `system/netlink` covers the non-OSI Linux kernel/userspace protocol; `examples/` holds the runnable injection examples |
| `rsl/` | `rsl` | owned-library facade (re-exports the above) |
| `deps/` | `deps` | blessed external-dependency stack |
| `bindings/` | `airspy`; `usdr-ffi`, `rust-dsdcc`, `bladerf`, `bladerf-sys` | `airspy` is a workspace member (links libairspy, which the CI image provides); the rest are **excluded** FFI workspaces (need native toolchains/libraries) |
| `tools/rust-skills/` | `xtask` (private) | independently versioned Rust engineering skills and adapters; not auto-activated |

## Standards (workspace-wide, in root config)

- **Deps** — inter-crate deps are `path` + `version` in `[workspace.dependencies]`; external
  versions are pinned there (and, for the blessed stack, in `deps`). `cargo deny` gates
  advisories/licenses; duplicate versions are warned (the facade pulls big trees).
- **Lints** — `[workspace.lints]`; members opt in with `[lints] workspace = true`. The shared
  unsafe policy is `unsafe_op_in_unsafe_fn = deny`; crates that guarantee zero unsafe pin
  `#![forbid(unsafe_code)]` at crate level (bnb); rawsock is `deny` with one `unsafe` block, in the `#[allow(unsafe_code)]` fn `link_addr`.
- **Formatting / toolchain / MSRV** — root `rustfmt.toml`; `rust-toolchain.toml` pins the stable
  version CI runs (a bump moves the image's `ARG` one change before it and `STABLE`; `docs/CI.md`); MSRV 1.85.
- **Rustdoc** — document the purpose and relevant semantics of public and private structs,
  enums, fields and variants. Separate every member of a struct or enum with one blank line
  when any member has a doc comment or attribute; keep entirely bare types tight.
- **Parsing performance: optimize the happy path.** When a change trades speed, prefer
  decoding valid input faster over failing faster. A marginal regression on a failure path
  (invalid input, rejected magic, `TrailingBytes`) is acceptable when it buys a happy-path
  gain; record both numbers. Failures that are expected often are hot paths, not error paths:
  `Incomplete` during streaming, dispatch fallthrough to a later variant, a probe that usually
  misses. Keep those fast or give an escape hatch. Worst-case failure cost must stay bounded
  and measured (no new allocation storms, quadratic work or stalls).
- **Versioning** — per-crate SemVer via `release-plz` (scope = crate name, e.g. `feat(dns): …`).
  Publication is opted in per package in `release-plz.toml`; today only the `bitsandbytes` pair
  (`bitsandbytes` + `bitsandbytes-macros`) is release-enabled and published to crates.io (see
  `codecs/bitsandbytes/docs/RELEASING.md`). Everything else stays `publish = false`.
- **Commits** — Conventional Commits (commitlint). **No `Co-Authored-By:` trailer.**

## FFI crates (`usdr-ffi`, `rust-dsdcc`, `bladerf`, `bladerf-sys`, `airspy`)

`usdr-ffi`, `rust-dsdcc` and `bladerf` (with `bladerf-sys`) are excluded workspaces; `airspy` is a
root member (below). The excluded ones stay out of the default workspace build/CI (they need a
C++ toolchain + system libs). Build them explicitly:
`cargo build --manifest-path bindings/usdr/Cargo.toml`. `rust-dsdcc` links the external DSDcc
library — its license governs distributed linked binaries.

`bindings/bladerf/` retains its own workspace with the `bladerf-sys` member in
`sys/`. It requires `libbladeRF` development headers/library and `libclang`.
CI compiles all targets and runs only hardware-free configuration tests; the
remaining device tests are opt-in and serial (`make -C bindings/bladerf test`).

`bindings/airspy/` is a fork of the MIT `airspy-rs` 0.4.0 crate (versioned 0.6.0: a
`Receiver` session that owns the device, caller-owned receive buffers with a caller-chosen
capacity, safe handle-only FFI; see its README).
It is a workspace member and links `libairspy` (≥ 1.0.6), so building its tests — including
`cargo test --workspace` — needs the library installed (Fedora `airspy-devel`, Debian/Ubuntu
`libairspy-dev`); the CI image provides it. `publish = false`, since the name belongs to
upstream on crates.io. Its hardware-free tests also run under Miri, without the library
(`cargo +nightly miri test -p airspy --lib -- rx:: error:: library::`, a few
seconds; `src/ffi/fake.rs` stands in for the session calls); device tests are `#[ignore]`d.
Miri is a local check only, never a cloud CI job:
run it before pushing a change to `rx.rs`, `ffi.rs` or the session lifecycle.

## Verify

### Routine local iteration

Keep checks proportional to the current edit, not the cumulative branch diff. Discussion,
inspection, and status questions do not trigger verification runs.

- Prose/guidance-only edits: review the diff and run `git diff --check`. Build docs or run
  doctests only when changed Rust examples, public API paths, or links need validation.
- Rust edits: run `cargo fmt --all --check`, focused tests for the affected package/behavior,
  and `cargo clippy -p <package> --all-targets -- -D warnings`.
  Enable the features needed by the changed code; do not test unrelated packages.
- Shared code, module moves, or feature wiring: add the relevant compile/test configurations
  (typically default and all-features), not the exhaustive feature matrix. Security-sensitive
  changes still require targeted regressions and independent review.
- Do not automatically run workspace-wide tests/Clippy, exhaustive feature or MSRV matrices,
  release-profile suites, fuzz campaigns, mutation campaigns, benchmarks, or container CI
  during ordinary editing. Reserve full local qualification for release preparation or an
  explicit request for broader verification. Crate full-tier checklists describe that scope,
  not a requirement to repeat it after each local edit.
- Reuse results while their relevant inputs are unchanged. Report exactly what ran; a focused
  local pass is not release qualification, and a cancelled run is not a pass.

### Release qualification and publication gates

Release preparation runs the affected product checks below plus its complete
feature, downstream, fuzz, compatibility, and performance qualification. The routine tier
does not bypass existing pre-push hooks or change hosted/scheduled CI selection.

```sh
cargo fmt --all --check
cargo clippy -p <affected-package> --all-targets
cargo test -p <affected-package>
cargo deny check
```

Before pushing a source, dependency, API, FFI, or CI change, run
`scripts/ci-local.sh pre-push` from a clean, committed worktree. It runs the jobs CircleCI
would generate for the change, unchanged, in the same pinned `rsl-ci` image under rootless
Podman: complete affected-package and downstream-consumer suites. The selector includes
optional/dev/build/platform dependencies, detached validation workspaces, and shared fixtures;
do not replace it with ad-hoc path filters.
Dependency-only manifest/lockfile deltas select users and old/new consumers, including
shared feature users. Shared build policy, central CI changes, unknown ownership, and
unavailable dependency-impact evidence select full routine coverage.
Use `pre-push --base REF` for an explicit comparison and `pre-push --full` for all routine checks.
Missing trunk history also selects full routine coverage. Full routine CI runs weekly;
ordinary prose-only changes run policy checks without Rust builds or fuzzing.
Fuzzing, packaging, compatibility and exhaustive feature/MSRV/cross-target qualification
are release-only and scoped independently to enabled products and their affected closure.
Use `scripts/ci-local.sh release --product NAME` for explicit qualification (never publication).
See [CI policy](docs/CI.md).

Set `CI_LOCAL_JOBS` (or `-j N`) to limit local container load; CircleCI remains the final
authority. Every run validates a self-contained temporary clone of the committed tree, so
linked worktrees and unstaged files never reach it. Never publish from that validation clone.
Changes reach `main` by fast-forward once their branch's `ci/circleci: rsl` status is green.
