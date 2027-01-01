# SRT packet boundaries

## 1. The caller supplies a datagram

Each UDP payload holds one packet. Its first bit selects one of two layouts.
They share the microsecond timestamp and destination socket ID. Reading the
fixed header borrows all remaining bytes even for a control type the library
does not know. This makes capture inspection independent of the state of
a session. The high-level data constructor chooses one complete live message.

## 2. Control payloads are separate views

A control header alone gives no guarantee about its payload. The caller can
read the acknowledgment fields with `Ack::decode` or inspect compressed loss
entries with `Loss::read`. The original packet remains available when a
payload is truncated or has an unknown layout. Wire values are retained
before applying any sequence-window policy.

## 3. Bounded work

The fixed header needs sixteen bytes. Reading an ACK uses a fixed number of
words. Each loss entry consumes one or two words and never allocates. An
invalid entry ends iteration after one error. A sender should validate the
entire list before acting, intersect each range with its outstanding packets
and deduplicate requests before queuing a retransmission.

## 4. Handshake extensions

Read the 48-byte base independently of the extension list. The type and
length of each extension are big-endian, and the length counts only the
four-byte words that follow it. The address and stream identifier reverse
bytes within each four-byte word. Preserve the raw address without guessing
its family. Decode stream names after reversing all their words, since a
multi-byte UTF-8 character can straddle a word boundary.

## 5. Caller and listener

`Call::start` encodes the fixed fields and the extensions once. The
induction borrows only the first 48 bytes. On receiving a clear HSv5 reply,
the caller rewrites those fixed fields and includes the extensions in the
conclusion. Retry the outstanding request without changing the socket,
cookie or sequence. Only the header timestamp advances.

Draft section 4.3.1 uses the listener's induction socket ID as the destination
for the conclusion. In a loopback exchange with libSRT 1.5.7 the listener
echoed the caller's ID, and the reference caller addressed its conclusion
to zero. Handle that echo separately. Use the final response's socket ID
for data and reject a zero final ID.

Advertise the 1.5.0 live message format, sender timestamps, late drop and
the two required legacy bits. The key selector bit means the sender
understands that field. The caller never offers key material or accepts
encrypted settings. Require the listener to confirm timestamped delivery,
late drop and periodic loss reports as specified for live mode in section 7.1.
A truncated reply leaves the outstanding request unchanged. An incompatible
reply or an explicit rejection ends the attempt.

The caller takes the greater of the sender and receiver delays
and limits flow and payload size to the smaller offer. Header sizes assume
base IPv4 or IPv6 without options. A driver can choose a smaller payload.

A connected UDP socket, elapsed time, fresh random identifiers, retries and
the total deadline belong to the driver. A packet for another session or
an unexpected phase cannot move the caller ahead or restart its clock.
