# rtp

Inspect one RTP media packet, update a field or write a packet into a
reusable buffer. This is a Rust library for the common one-marker-bit
header in [RFC 3550 §5](https://www.rfc-editor.org/rfc/rfc3550#section-5).
It works without an operating system, using `alloc` for output.

## Inspect and copy a datagram

Give `Packet::decode` exactly one RTP data packet. The contributing source
list, extension data, payload and padding borrow the original bytes.
Calling `write` on an unchanged packet reproduces every octet.

```rust
use rtp::{Header, Packet};

// The session mapped payload type 96 and supplied these starting values.
let header = Header::new(96, 1800, 7200, 42).marked(true);
let packet = Packet::new(header, &[0x61, 0x80]);
let mut bytes = Vec::new();
packet.write(&mut bytes)?;
let received = Packet::decode(&bytes)?;
received.check_v2()?;
assert_eq!(received.header, header);
assert_eq!(received.payload, &[0x61, 0x80]);
# Ok::<(), rtp::Error>(())
```

For a mixer, call `with_csrcs` with up to fifteen source identifiers in
host order. Read them back with `csrcs()`. Set `extension` to a profile
identifier and a slice of whole four-byte words. An empty extension is
different from no extension. A nonempty `padding` slice includes the count
byte at the end. Check `encoded_len()` against the transport budget before
writing. Invalid fields leave the previous contents of the buffer intact.

## Send MPEG-TS with RTP/AVP

Use `Mp2t` for [payload type 33](https://www.rfc-editor.org/rfc/rfc3551#section-6).
Group whole 188-byte packets. An RTP datagram budget of 1,328 bytes fits
seven, including the twelve-byte header. The sender writes into a reusable
buffer. A failed send leaves the sequence number and counts unchanged.

```rust
use rtp::{Mp2t, Packet, Sender};

// One null transport packet. A real session supplies random seeds.
let mut ts = [0xff; 188];
ts[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10]);
let mut sender = Sender::new(42, 65535);
let mut bytes = Vec::new();
let group = Mp2t::new(36_000, &ts)?;
let ready = group.prepare(&mut sender, &mut bytes)?;

// Pass ready.bytes() to the transport and confirm only on success.
let received = Mp2t::read(&Packet::decode(ready.bytes())?)?;
assert_eq!(received.bytes(), ts);
ready.sent();
assert_eq!(sender.next_sequence(), 0);
assert_eq!(sender.octet_count(), 188);
# Ok::<(), rtp::Error>(())
```

The [MP2T clock](https://www.rfc-editor.org/rfc/rfc2250#section-2)
tracks when the first payload byte should leave the sender. Supply it in
90 kHz ticks synchronized with the stream's program clock. Video PTS and
DTS describe other events. Set `discontinuity` only when the transmission
clock jumps. Sequence wrap, timestamp wrap and picture boundaries need no
marker. The mapper checks lengths and sync bytes, leaving transport header
and program validation to the MPEG-TS reader.

## Send a control report

After sending media, use `Sender::report` to write a compound RTCP datagram
with the confirmed packet and payload counts and one source description.
Keep a separate output buffer for control traffic. While a media packet
is pending, `ready.sender()` lets you report without counting it.

```rust
use std::time::Duration;
use rtp::{Mp2t, Sender, SenderReport};

let mut sender = Sender::new(42, 1234);
let mut data = Vec::new();
let mut control = Vec::new();
let payload = [0x47; 188];
Mp2t::new(90, &payload)?.prepare(&mut sender, &mut data)?.sent();

// Sample both clocks at the report instant, here half a second later.
let elapsed = Duration::from_millis(500);
let start = Duration::from_secs(1_750_000_000);
let ntp = SenderReport::ntp_from_unix(start + elapsed);
let timestamp = SenderReport::rtp_at(90, Mp2t::CLOCK_RATE, elapsed);
sender.report(ntp, timestamp, "VRwZlpNc5FZ31ANy")?.goodbye().write(&mut control)?;
assert_eq!(timestamp, 45_090);
assert_eq!(control.len(), 64);
# Ok::<(), rtp::Error>(())
```

Omit `goodbye()` until leaving the session. For a per-session canonical
name, draw at least 96 bits from a cryptographically secure random source.
[RFC 7022 §4.2](https://www.rfc-editor.org/rfc/rfc7022#section-4.2)
recommends Base64 encoding. Keep that name stable throughout the session.
This writer covers an active sender with no reception blocks. The caller
decides when to report and when a receiver report would be required.

## What the session supplies

- Choose independent random initial sequence numbers, timestamps and
  synchronization source identifiers. A sequence number counts packets
  modulo 65,536. A timestamp is in the payload clock and can repeat or
  move backward. Marker semantics also depend on the mapping.
- Separate control traffic before decoding media. Supply the payload type
  map, accepted extensions, source state and sequence checks. The common
  header alone cannot tell you the codec or authenticate the sender.
- Decode preserves unknown versions and padding contents. `check_v2()`
  checks field widths, version 2, zero filler and that padding leaves
  some media. It rejects types 72 and 73, which conflict with RTCP
  reports when marked. A session must also validate each payload.

Transports, timers, reorder queues and receiver feedback are outside this crate.
Run `cargo test -p rtp` at the workspace root for the tested example,
fixed packets, corruption cases and generated round trips.
