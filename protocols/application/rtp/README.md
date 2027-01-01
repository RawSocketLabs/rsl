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

## Send a complete payload

If the codec already provides the bytes for one packet, supply its timestamp
and marker. For example, [Opus](https://www.rfc-editor.org/rfc/rfc7587#section-4)
uses one complete Opus packet per RTP packet, a 48 kHz clock and a clear
marker for continuous audio without silence suppression.

```rust
use rtp::{Packet, Sender};

// An agreed payload type of 111 and a 20 ms Opus silence packet.
let mut sender = Sender::new(42, 1800);
let mut out = Vec::new();
let opus = [0xf8, 0xff, 0xfe];
let ready = sender.prepare_payload(111, 7200, false, &opus, &mut out)?;
assert_eq!(Packet::decode(ready.bytes())?.payload, opus);
// After the transport accepts ready.bytes() in full:
ready.sent();
assert_eq!(sender.next_sequence(), 1801);
assert_eq!(sender.octet_count(), 3);
# Ok::<(), rtp::Error>(())
```

Check the codec framing and datagram limit before sending. This method adds
a twelve-byte header and leaves the payload intact. It never splits a packet.

## Send raw AAC from MP4

Use one complete access unit per packet in
[RFC 3640 AAC-hbr mode](https://www.rfc-editor.org/rfc/rfc3640#section-3.3.6).
Negotiate `MPEG4-GENERIC` with the sample rate and channel count. In SDP,
set `streamtype=5`, the decimal audio `profile-level-id`, `mode=AAC-hbr`
and `config` with the complete `AudioSpecificConfig` in hex. Use
`sizeLength=13`, `indexLength=3` and `indexDeltaLength=3` on the same
`a=fmtp` line.
For AAC-LC with 1024 samples per frame, advance the timestamp by 1024
per packet at the sample rate. Supply raw access units without ADTS.

```rust
use rtp::{AacHbr, Packet, Sender};

let mut sender = Sender::new(42, 1800);
let mut out = Vec::new();
let sample = [0x01, 0x18, 0x20, 0x07]; // Example bytes for framing only.
let frame = AacHbr::new(7200, &sample)?;
let packet = frame.prepare(&mut sender, 97, 1200, &mut out)?;
let received = Packet::decode(packet.bytes())?;
assert_eq!(AacHbr::read_single(&received, 97)?, frame);
packet.sent();
# Ok::<(), rtp::Error>(())
```

Check `AacHbr::datagram_len` on the largest frame before transmission.
Each frame must fit its 13-bit byte count and the datagram budget.
`read_single` checks this sender's subset. A general receiver must also
handle interleaving, aggregation and fragments.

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

## Send H.264 without a transport stream

Negotiate [non-interleaved mode](https://www.rfc-editor.org/rfc/rfc6184#section-6.3)
(`packetization-mode=1`) and a payload type with the receiver. Pass each NAL
in decoding order, starting with its header, without a start code or length.
Use the picture's 90 kHz sampling timestamp for all its NAL units. Timestamp
order can differ from packet order for B pictures.

```rust
use rtp::{H264, Packet, Sender};

// A synthetic NAL and a tiny budget to demonstrate fragmentation.
let nal = [0x65, 1, 2, 3, 4, 5, 6, 7, 8];
let mut sender = Sender::new(42, 1800);
let mut bytes = Vec::new();
let mut packets = sender.h264(96, 7200, &nal, true, 17)?;
while let Some(pending) = packets.prepare(&mut bytes)? {
    let packet = Packet::decode(pending.bytes())?;
    assert!(matches!(H264::read(&packet, 96)?, H264::FuA { .. }));
    // Pass pending.bytes() to the transport. Only confirm a successful send.
    pending.sent();
}
assert_eq!(sender.packet_count(), 3);
assert_eq!(sender.octet_count(), 14);
# Ok::<(), rtp::Error>(())
```

Set the fourth argument to `true` only on the last NAL in the access unit.
A NAL that fits travels whole. Larger units use FU-A. Retrying a dropped
packet on the same packetizer keeps the sequence number and payload.
Dropping the entire packetizer ends the attempt for that NAL.

`H264::read` also accepts STAP-A and checks the whole aggregate before
`units()` exposes its members, skipping reserved NALs individually. Assemble
fragments in sequence order, including empty fragments. The simplest way to
handle loss is to discard the incomplete NAL.
A marker alone cannot establish that all fragments arrived. Use
`Packet::decode` for the exact bytes of other mappings and malformed payloads.

## Reassemble H.264

Give one assembler the ordered packets of one source. Remove duplicates
and reorder first. Its byte limit includes the NAL header. Singles and
aggregate members borrow the packet. Fragmented NALs reuse one buffer.

```rust
use rtp::{H264Assembler, Header, Packet};

let mut video = H264Assembler::new(96, 4 * 1024 * 1024);
let start = Packet::new(Header::new(96, 65535, 9000, 7), &[0x7c, 0x85, 1]);
let end = Packet::new(Header::new(96, 0, 9000, 7), &[0x7c, 0x45, 2]);
assert_eq!(video.push(&start)?.count(), 0);
let mut complete = video.push(&end)?;
assert!(!complete.interrupted());
assert_eq!(complete.next(), Some(&[0x65, 1, 2][..]));
assert!(!video.reset()); // No unfinished NAL at end of stream.
# Ok::<(), rtp::Error>(())
```

Check `interrupted()` before iterating. A fresh start can displace an
incomplete NAL while delivering valid new data. An error also discards
pending fragments. A gap within a fragmented NAL never yields a prefix.
A set F bit on any fragment survives in the reconstructed header.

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
