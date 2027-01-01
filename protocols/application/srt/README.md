# srt

Inspect one SRT UDP payload or assemble one for a media session.
The crate uses `no_std` and `alloc`. A decoded packet borrows its payload.
The caller owns the datagram boundary, sender clock and socket identifiers.

```rust
use srt::{Header, Packet, Position};

let payload = [0x47; 188];
let packet = Packet::data(71, 3, 20_000, 42, &payload);
let mut wire = Vec::new();
packet.write(&mut wire)?;
let read = Packet::decode(&wire)?;
assert_eq!(read.payload, payload);
assert!(matches!(read.header, Header::Data {
    sequence: 71, position: Position::Single, ..
}));
# Ok::<(), srt::Error>(())
```

`Packet::prefix` builds only the 16-byte header for a caller with a separate
payload buffer. The header keeps unknown control types and reserved bits.
Inspect the control type before interpreting the control information field.

```rust
use srt::{Ack, Header, Loss, Packet, control};

let bytes = [0, 0, 0, 71, 0x80, 0, 0, 74, 0, 0, 0, 90];
let packet = Packet::control(control::NAK, 0, 30_000, 42, &bytes);
if let Header::Control { kind: control::NAK, .. } = packet.header {
    let mut entries = Loss::read(packet.payload);
    assert_eq!(entries.next(), Some(Ok(Loss::Single(71))));
    assert_eq!(entries.next(), Some(Ok(Loss::Range { first: 74, last: 90 })));
    assert_eq!(entries.next(), None);
}
assert_eq!(Ack::decode(&[0, 0, 0, 71])?.next_sequence(), 71);
# Ok::<(), srt::Error>(())
```

An ACK names the first packet still needed. NAK ranges include both endpoints.
Validate feedback against the active session and outstanding packets before
applying it. The decoder preserves raw control payloads even when their layouts
are unknown. It performs no network operations or encryption.

## Read the start of a connection

A handshake has 48 fixed bytes and an ordered list of extensions. Keep the
tail separate so unknown extensions can pass through unchanged. These are
the bytes before the UDP layer, with a caller-selected ID and sequence.

```rust
use srt::handshake::{Extension, Handshake, SID};
use srt::{Packet, control};

let local = "127.0.0.1".parse().unwrap();
let hello = Handshake::induction(42, 71, local);
let body = hello.to_bytes().unwrap();
let first = Packet::control(control::HANDSHAKE, 0, 0, 0, &body);
let (read, tail) = Handshake::read(first.payload)?;
assert_eq!(read.socket, 42);
assert_eq!(read.initial, 71);
assert!(tail.is_empty());

let mut extensions = Vec::new();
Extension::append_stream_id("studio/main", &mut extensions)?;
for part in Extension::read(&extensions) {
    let part = part?;
    if part.kind == SID {
        assert_eq!(part.stream_id()?, "studio/main");
    }
}
# Ok::<(), srt::Error>(())
```

Use `Parameters::decode_exact` on the body of a handshake request or
response extension. Its two latency fields are in milliseconds. For
stream identifiers, the text helpers accept one to 512 UTF-8 bytes and
reserve NUL for end padding. The raw view also preserves other encodings.

## Reference

The layout follows sections 3 and 3.2.4–5 and Appendix A of the
[September 2021 SRT draft](https://www.ietf.org/archive/id/draft-sharabayko-srt-01.txt).
The individual draft expired. Use the repository's pinned copy for the field
definitions and test the required features with the intended peer.

```sh
uv run scripts/standards.py fetch ietf-sharabayko-srt
```
