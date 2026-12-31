# rsl — the RawSocket Labs stack

A single Cargo workspace for the public RSL stack. The crates are **published independently**
as each is release-enabled (today: `bitsandbytes`), but they're **developed in lockstep** —
inter-crate dependencies are in-workspace `path` + `version` deps, so there's one lockfile and
no cross-repo version pinning to keep in sync.

## Crates

- **`bitsandbytes`** (`codecs/bitsandbytes/bnb`) + **`bitsandbytes-macros`** — the owned, bit-aware
  binary codec (imported as `bnb`). `no_std`, zero `unsafe`.
- **[`btf`](codecs/btf/README.md)** — borrowed Linux BTF type layouts, checked field offsets
  and enum values (`no_std` + `alloc`, unpublished prototype).
- **[`rsl-ebpf`](observability/ebpf/README.md)** — Rust kernel programs, offline ELF linking,
  native Linux loading and replayable ring reads (unpublished).
  [Start with one event](observability/ebpf/guide/README.md), [generate an observer](observability/ebpf/guide/first-program.md)
  or [check hook coverage](observability/ebpf/guide/hooks.md).
- **[`xml`](codecs/xml/README.md)** + **`xml-macros`** — namespace-aware UTF-8 XML, typed messages,
  bounded streaming and optional source preservation (`no_std` + `alloc`, unpublished).
- **[`soap`](protocols/application/soap/README.md)** — SOAP 1.2 document/literal replies,
  targeted headers, remote faults and explicit service checks over `xml` (`no_std` + `alloc`, unpublished).
- **`rawsock`** (`transports/rawsock`) — dual-use, layered raw-packet I/O (L2/L3/L4).
- **`usb`** (`transports/usb`) — owned USB host access (Linux usbfs backend; unpublished).
- **`crypto`** (`crypto/core/`) — accuracy-first cryptographic primitives and protection
  contracts, including a readable AES-128-GCM path designed to make every byte transformation
  inspectable and independently testable.
- **`crypto-legacy`** (`crypto/legacy/`) — separately opted-in historical and broken
  primitives for controlled interoperability, capture decoding, fixtures, and teaching; it is
  never included by the facade's bundles.
- **`os-random`** (`crypto/os-random/`) — the operating system's random generator as a
  `crypto::RandomSource`; the one place the workspace asks an operating system for randomness.
- **`asn1`**, **`x509`**, **`pki`** (`pki/*`) — strict DER transport, borrowed
  certificate syntax with exact signed-byte preservation, and fail-closed path validation.
- **`compression`** (`codecs/compression/`) — stateful compression and decompression, with DEFLATE and zlib.
- **`error-correction`** (`codecs/error-correction/`) — error-correction encoding/decoding contracts
  with correction reports rather than a misleading lossless-transform abstraction.
- **`rfus`** (`types/rfus`) — RF frequency / sample-rate / scan-target parsing.
- **`uri`** (`types/uri`) — URI encodings; so far, percent-encoding of form and query data.
- **`media`** (`media/media`) — opens MP4, MOV, Matroska, WebM, Ogg, FLAC, WAV, JPEG and PNG files and describes them in the same
  terms, saying what is damaged and what was not read. Remuxes them and takes out tracks without
  coding anything anew, cuts them to a range of time, and turns MP4 and Matroska files into each other.
  Converts FLAC and WAV files, Opus in Ogg files, and tracks of FLAC, Opus and PCM, to WAV and FLAC.
  Encodes AV1, H.264, HEVC and VP9 video as H.264 in MP4 or Matroska. MP4 can keep the original audio.
  Makes PNG and JPEG thumbnails
  of these videos, Motion JPEG and still images.
  The crates after the next are what it is built on.
- **`media-cli`** (`media/cli`) — the program `rmedia`: `rmedia inspect` prints what `media` says of a
  file, as a table or as JSON, `cut`, `extract` and `remux` make new ones, and `convert` turns FLAC,
  Opus and PCM into WAV and FLAC. `convert --video h264 --audio copy` encodes the pictures and keeps
  the original sound in MP4. `convert --video-only h264` encodes a silent MP4 or Matroska file.
  `thumbnail` makes a PNG or JPEG file of a picture of a
  video, or of an image.
- **`media-types`** (`media/types`) — audio and video packets and track timing as containers store
  them.
- **`media-matroska`** (`media/containers/matroska`) — reads Matroska and WebM tracks and packets
  with their byte offsets, and makes new files from them or from packets of other files, doing no I/O
  itself.
- **`media-isobmff`** (`media/containers/isobmff`) — reads MP4 and MOV tracks and packets with their
  byte offsets, from whole and fragmented files, and copies them into new files, doing no I/O itself.
- **`media-wav`** (`media/containers/wav`) — reads WAV files, also those that are wrong about their size, and writes
  them at any length with samples of 1 to 32 bits, doing no I/O itself.
- **`media-ogg`** (`media/containers/ogg`) — reads Ogg files: their streams, pages and packets, with byte offsets, also
  from damaged files, doing no I/O itself.
- **`media-flac`** (`media/codecs/flac`) — decodes and encodes FLAC, one frame at a time, doing no I/O
  itself.
- **`media-opus`** (`media/codecs/opus`) — decodes Opus in all its modes, also surround, and reads its packets and
  headers, doing no I/O itself.
- **`media-picture`** (`media/picture`) — decoded pictures as decoders hand them over and encoders take them: planes of
  samples, how they are laid out and what their colors mean. It also makes small, upright pictures in red, green and
  blue of them, transparent ones too, and recognizes the color profiles (ICC) of well-known colors.
- **`media-h264`** (`media/codecs/h264`) — takes H.264 streams and packets apart, reads the parameter sets and what
  each slice says before its samples, and decodes pictures, including interlaced streams. Its
  [encoder](media/codecs/h264/README.md) turns progressive 8-bit 4:2:0 pictures into Constrained Baseline samples.
- **`media-h265`** (`media/codecs/h265`) — reads H.265 (HEVC) units from byte streams, MP4 and Matroska packets
  and track configurations, including layer limits and clocks in video parameter sets. Decodes intra
  and inter pictures, with their display timing and crop information.
- **`media-av1`** (`media/codecs/av1`) — reads AV1 sequence and frame headers and decodes pictures in display order,
  including inter prediction and film grain, doing no I/O itself. With caller-supplied anchor pictures,
  `Decoder::camera` also decodes individual entries from a tile list.
- **`media-png`** (`media/codecs/png`) — encodes gray and RGB pictures, also transparent ones, as PNG images with 8 or
  16 bits, and says what their colors mean. It decodes all kinds of PNG images, also damaged ones, or only says what a
  file has, doing no I/O itself.
- **`media-jpeg`** (`media/codecs/jpeg`) — encodes gray and RGB pictures as JPEG images, for a quality from 1 to 100 and
  with colors at full or half the resolution. It decodes baseline and progressive JPEG images, also damaged ones, or
  only says what a file has, doing no I/O itself.
- **`devices/*`** — pure-Rust device drivers with their simulators, parity oracles and shared
  chip crates (unpublished; see `devices/AGENTS.md`).
- **`protocols/*`** — from-scratch, dual-use protocol implementations on `bnb`: the OSI-layer
  crates `ethertype`, `ethernet`, `arp`, `tcp`, `udp`, `ip`, `icmp`, `socks`, `tls`, `dns`,
  `rtltcp`, `http1` and `cookie` (text protocols, hand-rolled rather than on `bnb`), and
  `sangfor-atrust-sig`, `sangfor-atrust-wire` and `sangfor-atrust` (the Sangfor aTrust VPN client crates, in progress), plus `protocol-examples` (runnable injection examples, unpublished), and
  **`netlink`** (`protocols/system/netlink`) for strict Linux route/generic-netlink
  transport and typed link, address, route, rule, and WireGuard operations.
- **`rsl`** — the owned-library facade: one feature-gated re-export of the crates above.
- **`deps`** — the blessed external-dependency stack (pins + re-exports third-party crates).
- **`airspy`** (`bindings/airspy`) — libairspy bindings (workspace member; needs libairspy
  ≥ 1.0.6 installed: `airspy-devel` / `libairspy-dev`).
- **`usdr-ffi`, `rust-dsdcc`, `bladerf`, `bladerf-sys`** (`bindings/*`) — FFI/SDR bindings
  (excluded from the default build; need native toolchains/libraries).

## Engineering tooling

- **`tools/rust-skills`** — the canonical, independently versioned RSL Rust engineering
  skills, adoption templates, generated agent adapters, and eval fixtures. It has its own
  Cargo workspace and does not activate skills merely by being present in this repository.

## Consuming

Depend on an individual crate, or on the `rsl` facade for the owned libraries and `deps`
for blessed externals. See each crate's README and `rsl/README.md`.

## Standards

The text of outside standards is never committed: most publishers allow reading, not
redistribution. [`standards.toml`](standards.toml) pins the media standards by edition, link and
hash, and says which anyone can download and which must be bought.

```sh
scripts/standards.py          # what you have, what is free, what must be bought and where
scripts/standards.py fetch    # download the free ones and check that they are the pinned editions
```

The script needs Python 3.11 or newer. Building and testing need none of the documents. Save one you
bought in the folder the first command prints, under the name it prints, and it is listed as here.

## Developing

```sh
cargo build --workspace       # all but the excluded FFI workspaces; airspy needs libairspy
cargo test --workspace
```

Excluded FFI workspaces build on their own (`cargo build --manifest-path bindings/usdr/Cargo.toml`) given a native
toolchain. The [bladeRF workspace](bindings/bladerf/README.md) additionally requires `libbladeRF`
development headers/library and `libclang`. See `AGENTS.md` for the workspace-wide standards.

Licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) at your option.
Imported bladeRF bindings retain their upstream [MIT license](bindings/bladerf/LICENSE).
