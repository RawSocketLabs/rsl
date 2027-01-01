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

## Reference

The layout follows sections 3 and 3.2.4–5 and Appendix A of the
[September 2021 SRT draft](https://www.ietf.org/archive/id/draft-sharabayko-srt-01.txt).
The individual draft expired. Use the repository's pinned copy for the field
definitions and test the required features with the intended peer.

```sh
uv run scripts/standards.py fetch ietf-sharabayko-srt
```
