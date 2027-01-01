# application/dash

MPEG-DASH, ISO/IEC 23009-1. The refcheck protocol name is `dash`.

> Canonical agent guide. `CLAUDE.md` links here. The [workspace](../../../AGENTS.md)
> and [protocol](../../AGENTS.md) guides also apply.

## Scope

Static MPDs describe a square-pixel, progressive, constant-rate AVC track,
a mono or stereo AAC-LC track, or one of each in numbered ISO BMFF files. No I/O, allocation, optional features, HTTP
client, encryption, live updates or media inspection.

## Entry points

- [`Vod::new`](src/lib.rs) validates integer clock arithmetic, picture
  boundaries and segment rates. Callers verify the segment contents and
  supply the raw first PTS. Omit media edits. The MPD alone maps that
  timestamp to zero. The public fields allow raw descriptions.
- [`Aac::new`](src/audio.rs) keeps the first coded timestamp, first audible
  timestamp and audible sample count distinct. `Vod::with_audio` checks
  both tracks and ends the Period at the shorter duration. Even the last
  frame on each track must overlap the resulting Period.
- `Display` groups equal durations and emits fixed XML with numeric
  substitutions. Keep the default namespace. Some format probes fail
  to recognize a prefixed root. Use the workspace XML codec if any
  arbitrary text is added in future.
- From the workspace root, `uv run scripts/standards.py fetch dash-if-iop
  dash-if-timing etsi-ts-103-285 rfc6381` obtains the open references.
  `uv run scripts/standards.py list iso-iec-23009-1` gives the publisher
  and the filename for a personal copy.

## Tests

`cargo test -p dash` runs the examples, [audio and combined tracks](tests/audio.rs),
[namespace and timeline
checks](tests/contract.rs) and [numeric edge cases](tests/adversarial.rs).
The namespace checks use the workspace XML reader on the pinned toolchain.
The library itself supports Rust 1.85.
