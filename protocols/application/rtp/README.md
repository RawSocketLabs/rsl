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

There are no transports, timers, reorder queues or RTCP reports here.
Run `cargo test -p rtp` at the workspace root for the tested example,
fixed packets, corruption cases and generated round trips.
