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

## Call a live listener

Use `Call` for one-way cleartext delivery. The driver supplies the local
address, fresh socket ID and initial sequence number. The fixed values below
make the example repeatable. The stream ID is public and optional.

```rust
use core::time::Duration;
use srt::{Call, Packet};

let call = Call::default().latency_ms(150).stream_id("studio/main");
call.validate()?; // Can run before opening a socket.
let mut caller = call.start("127.0.0.1".parse().unwrap(), 42, 71)?;
let mut bytes = Vec::new();
caller.request(Duration::ZERO).unwrap().write(&mut bytes)?;
assert_eq!(bytes.len(), 64);

// After loss, send the same request with the current clock.
let retry = caller.request(Duration::from_millis(250)).unwrap();
assert_eq!(retry.timestamp, 250_000);
assert_eq!(retry.payload, Packet::decode(&bytes)?.payload);
# Ok::<(), srt::Error>(())
```

Pass replies from the selected listener to `caller.receive(&packet)`.
On `Ok(true)`, send the next request or take the negotiated parameters
from `caller.connection()`. On `Ok(false)`, keep waiting with the same
deadline, including after a truncated reply. A live listener must allow
timestamped messages, late drop and periodic loss reports. A rejection
carries the listener's reason code. Use a finite
connection timeout and keep the same monotonic clock for data and control.
Encrypted sessions, file transfers and rendezvous are outside this caller.

## Send one live message per packet

Turn the agreement into a `Sender`. For MPEG-TS, group whole 188-byte packets
up to `connection.payload_limit()`. Seven fit when the path MTU is 1500.
Keep the same clock used for the handshake.

```rust
use core::time::Duration;
use srt::{Connection, Sender};

fn ready(
    sender: &mut Sender,
    now: Duration,
    message: &[u8],
    datagram: &mut Vec<u8>,
) -> Result<bool, srt::Error> {
    let Some(packet) = sender.send(now, message)? else {
        return Ok(false); // Keep this message and try again later.
    };
    packet.write(datagram)?;
    Ok(true)
}

fn after_handshake(connection: Connection) -> Sender {
    connection.sender()
}
```

At each media deadline, process pending feedback and due repairs first.
Send any packet returned by `receive` immediately. Use `deadline` to wake
for `poll` even during a gap in the media. A packet from `poll` can be
a repair or an idle keep-alive. Wait for both the source timestamp and
`send_at` before submitting the next message. If `send_at` returns `None`,
service feedback and timers until there is room. Bound the driver's wait
for a stalled peer. Abort on a socket write failure.

After the final input, keep serving feedback and timers until `drain_at`
returns a time and that time has passed. Allow extra time for delivery
jitter, then send `shutdown`. An acknowledgment records receiver progress.
A live receiver can advance past a late packet without playing it.

## Reference

The layout follows sections 3–4, 5.1, 7.1 and Appendix A of the
[September 2021 SRT draft](https://www.ietf.org/archive/id/draft-sharabayko-srt-01.txt).
The individual draft expired. Use the repository's pinned copy for the field
definitions and test the required features with the intended peer.

```sh
uv run scripts/standards.py fetch ietf-sharabayko-srt
```
