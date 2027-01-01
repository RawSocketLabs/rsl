# application/srt

SRT datagrams. The refcheck name is `srt` and the pinned reference is
`ietf-sharabayko-srt`, revision 01.

> This file adds to the [protocol group guide](../../AGENTS.md) and the
> [workspace guide](../../../AGENTS.md).

## Status and boundaries

`Packet::decode` and `Packet::prefix` work on a single UDP payload.
The caller owns the datagram boundary and the lifetime of all borrowed bytes.
No sockets, clock reads, randomness, injection or unsafe code. Keep `no_std + alloc`.

- `src/lib.rs` holds the public header, packet, type numbers and errors.
- `src/wire.rs` maps the two fixed headers to big-endian bitfields.
- `src/handshake.rs` handles the fixed handshake, extensions and stream names.
- `src/caller.rs` advances a cleartext sender through the two HSv5 exchanges.
- `src/feedback.rs` interprets ACKs and compressed NAK entries.
- `src/sender.rs` applies flow credit and schedules live messages and repairs.
- `src/window.rs` holds bounded in-flight data and intersects loss requests.
- [Design](DESIGN.md) records how parsing is separated from session checks.

## Wire values

Preserve unknown types, subtypes, reserved bits and the exact control payload.
Reject field overflow before changing an output buffer. Do not expand loss
ranges while reading them. Session-specific checks belong at the point where
the sender decides whether to act on a message.

## Check a change

Use `cargo test -p srt` for examples, fixed layouts and short-input cases.
Run `cargo clippy -p srt --all-targets -- -D warnings` and the workspace format
check. Fetch the pinned Internet-Draft with
`uv run scripts/standards.py fetch ietf-sharabayko-srt`.
It has expired. Check any behavior it leaves unclear with the intended peer.
Keep the document outside Git. Exercise retries, wrap and expiry with an
explicit elapsed time. Check wire changes with an independent listener.
