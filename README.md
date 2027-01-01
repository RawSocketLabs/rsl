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
- **[`media`](media/media/src/lib.rs)** — Rust builders for inspecting files, copying tracks, cutting clips,
  converting audio and video, making thumbnails, packaging HLS and DASH, and sending timed MPEG-TS and RTP.
  Inspect the stored packets and clocks directly or ask for a plan that describes the output
  and any changes to timing or metadata.
- **[`media-cli`](media/cli/README.md)** — the `rmedia` program. Start with `rmedia inspect movie.mp4`,
  add `--json` for a script, or try `rmedia hls movie.mp4 stream --plan` to preview a package.
  See the [FFmpeg command equivalents](media/cli/README.md#instead-of-ffmpeg-and-ffprobe) and
  [current limits](media/cli/README.md#what-it-cant-do-yet).
- **`media-types`** (`media/types`) — stored audio and video packets, track timing, and segment
  byte ranges with exact end times.
- **`media-matroska`** (`media/containers/matroska`) — reads Matroska and WebM tracks and packets
  with their byte offsets, and makes new files from them or from packets of other files, doing no I/O
  itself.
- **`media-isobmff`** (`media/containers/isobmff`) — reads MP4 and MOV tracks and packets with their
  byte offsets, from whole and fragmented files, and copies them into new files, doing no I/O itself.
- **[`media-mpegts`](media/containers/mpegts/README.md)** — reads transport packets, program tables and
  PES data, tracks changes in program assignments and writes single-program H.264 streams.
- **[`dash`](protocols/application/dash/README.md)** — writes static manifests for numbered AVC segments.
  [Package a video](media/cli/README.md#serve-a-video-on-demand-with-dash) or
  [check playback and seeking](media/cli/README.md#check-dash-playback-locally).
- **[`hls`](protocols/application/hls/README.md)** — writes on-demand playlists addressing byte ranges
  in a fragmented MP4 or an MPEG transport stream.
- **[`rtp`](protocols/application/rtp/README.md)** — reads and writes individual RTP media packets,
  borrowing their payloads and preserving header extensions and padding.
- **[`rtsp`](protocols/application/rtsp/README.md)** — handles streaming control for
  [interleaved playback](media/cli/README.md#serve-a-track-over-rtsp).
- **[`srt`](protocols/application/srt/README.md)** — negotiates and sends cleartext live messages
  with bounded retransmission. [Send a video](media/cli/README.md#send-video-over-srt).
- **`media-wav`** (`media/containers/wav`) — reads WAV files, also those that are wrong about their size, and writes
  them at any length with samples of 1 to 32 bits, doing no I/O itself.
- **`media-ogg`** (`media/containers/ogg`) — reads Ogg pages and packets with byte offsets, reports
  damaged streams and writes a logical stream of complete packets.
- **`media-flac`** (`media/codecs/flac`) — decodes and encodes FLAC, one frame at a time, doing no I/O
  itself.
- **[`media-opus`](media/codecs/opus/README.md)** — decodes SILK, CELT and hybrid packets, including
  multistream audio. Encodes mono or stereo 48 kHz audio as 20 ms full-band CELT packets.
- **`media-picture`** (`media/picture`) — decoded pictures as decoders hand them over and encoders take them: planes of
  samples, how they are laid out and what their colors mean. It also makes small, upright pictures in red, green and
  blue of them, transparent ones too, and recognizes the color profiles (ICC) of well-known colors.
- **`media-h264`** (`media/codecs/h264`) — takes H.264 streams and packets apart, reads the parameter sets and what
  each slice says before its samples, and decodes pictures, including interlaced streams. Its
  [encoder](media/codecs/h264/README.md) turns progressive 8-bit 4:2:0 pictures into Constrained Baseline samples.
- **`media-h265`** (`media/codecs/h265`) — reads H.265 (HEVC) units from byte streams, MP4 and Matroska packets
  and track configurations, including layer limits and clocks in video parameter sets. Decodes intra
  and inter pictures, with their display timing and crop information.
- **[`media-av1`](media/codecs/av1/README.md)** — reads sequence and frame headers, decodes pictures
  in display order with inter prediction and film grain, and encodes 8-bit 4:2:0 video.
  With caller-supplied anchor pictures, `Decoder::camera` also decodes individual entries from a tile list.
- **`media-vp9`** (`media/codecs/vp9`) — splits indexed packets into frames, reads headers and
  decodes pictures, including frames that reuse a previous picture.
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
