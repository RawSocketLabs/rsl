# application/hls

HTTP Live Streaming, [RFC 8216](https://www.rfc-editor.org/rfc/rfc8216).
The refcheck protocol name is `hls`.

> Canonical agent guide. `CLAUDE.md` links here. The [workspace](../../../AGENTS.md)
> and [protocol](../../AGENTS.md) guides also apply.

## Status and scope

The crate writes on-demand media playlists for one fragmented MP4 (version 6)
or one MPEG transport stream (version 4). It has no dependencies, features, sockets, file access or allocation.
It does not inspect media bytes, fetch segments, manage keys or handle live updates.

## Entry points

- [`Vod::new`](src/lib.rs) checks the relative name, initialization range,
  segment order and durations and computes a whole-second target.
- `Vod::mpeg_ts` checks transport ranges for whole 188-byte packets. Callers supply
  a PAT and PMT in each segment and preserve counter and timestamp continuity.
- `Display` writes the text with explicit byte offsets. The public fields
  also allow raw construction. The checked path leaves segment independence
  unspecified because that claim requires knowledge of the media.
- The pinned standard lives outside the checkout. From the workspace root
  use `uv run scripts/standards.py fetch rfc8216`.

## Testing

`cargo test -p hls` runs the example, exact playlist bytes and time and
offset checks in [contract](tests/contract.rs), and invalid names, ranges
and duration limits in [adversarial](tests/adversarial.rs).
