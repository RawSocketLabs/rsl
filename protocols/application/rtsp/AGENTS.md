# application/rtsp

RTSP 1.0 and 2.0 message framing and an RTSP 1.0 playback server, RFC 2326 and RFC 7826. The refcheck name is `rtsp`.

> This file adds to the [protocol group guide](../../AGENTS.md) and the
> [workspace guide](../../../AGENTS.md).

## Status and boundaries

`Item::parse` borrows a complete item. `Decoder::feed` takes successive chunks,
retains a partial item and leaves later items with the caller. `Line::encode`
writes control messages and `Frame::prefix` writes the interleaved header.
See [the design](DESIGN.md) for limits and ordering.

- `src/text.rs` owns start lines, header fields and the meaning of Content-Length.
- `src/wire.rs` uses the workspace bitfield codec for the big-endian binary prefix.
- `src/decoder.rs` owns partial input and stops at the next item boundary.
- `src/playback.rs` owns session state, `src/playback/requests.rs` chooses replies
  and `src/transport.rs` negotiates a channel pair. `tests/playback.rs` exercises
  these paths without a network.

No sockets, polling, packet injection, features or unsafe code. Keep the crate
`no_std + alloc`. Network I/O, scheduling and handling a closed stream are
caller decisions.

## Wire values and validation

Retain unknown tokens, field order and repeated fields. Validate message
boundaries before passing any value to application code. A single-value lookup
must reject duplicates. A caller reading a list uses the ordered field iterator.
Content-Length is in octets, including for non-text bodies. Document any new
framing restriction in the README and cover it in both parsing paths.

## Check a change

Use `cargo test -p rtsp` for examples, byte vectors and every split of a
pipeline. `tests/adversarial.rs` checks invalid input and the exact size limits.
Use `cargo clippy -p rtsp --all-targets -- -D warnings` and the workspace
format check. The pinned text is available through
`uv run scripts/standards.py fetch rfc2068 rfc2326 rfc7826`. Keep it outside Git.
