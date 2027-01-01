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

## 6. One-way live delivery

The driver supplies each complete message at its media time. Apply the
fixed maximum bandwidth mode of section 5.1 to original and retransmitted
packets together. Use the moving average payload plus the SRT header.
The default ceiling is 125,000,000 bytes per second. After a delay the next
interval starts at the actual send time, so a paused driver cannot build up
credit for a burst. A message uses the unordered bit specified in section
7.1. The listener uses timestamps to place messages in order.

Keep a consecutive prefix of outstanding packets in a rotating queue.
An acknowledgment can remove only a prefix. Reuse retired slots for new
data. The smaller flow window bounds the queue to at most 8192 packets
of at most 1456 payload bytes each. A light ACK advances the sequence
without advertising fresh space. Subtract the released slots from the
advertised free space before limiting new sends by the flow window. A
full ACK overtaken within the last window still receives a reply, but
cannot restore old credit or timing. A full ACK needs an immediate
ACKACK with the matching serial. At the same sequence position, compare
wrapping peer timestamps across small and full ACKs. Break ties with the
full ACK serial. Check expiry before applying feedback.

Read each loss request as an interval relative to the oldest outstanding
sequence in the 31-bit sequence space. Reject the whole report if a range
is ambiguous or the list is damaged. Clip, sort and merge while visiting
the active slots so a report cannot make the sender enumerate arbitrary
sequence numbers. Each slot can be queued once at a time. Serve requests
in sequence order before new messages, with the original timestamp and
the retransmission bit. Sequence numbers wrap to zero and live message
numbers wrap to one, matching libSRT.

Use the smoothed RTT, variation and backoff of sections 4.10 and 5.1.2
for missing acknowledgments. Before the first timeout, an idle period
of half the latency (at least 20 ms) permits one earlier retry. This
covers a lost final packet without a later sequence gap. Only progress
in the cumulative acknowledgment resets the backoff.

Keep packets for the greater of one second and 1.25 times the delivery
delay (section 4.6). Fail the transfer on expiry so the application can
report missing feedback. The receiver may independently skip late packets.
Do not infer successful playback from cumulative acknowledgment.

## 7. Empty controls

Sections 3.2.3, 3.2.7 and 3.2.8 define no control fields for keep-alive,
shutdown and ACKACK. In loopback tests libSRT 1.5.7 ignored a header-only
shutdown and logged a size error for a header-only ACKACK. Include the
same four zero bytes as the reference sender. Accept a shutdown either
without a payload or with one zero word.
