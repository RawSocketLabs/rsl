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

## 5. Scope

These views do not establish sessions, deliver payloads, correct timestamps
or process keys. They use the archived Internet-Draft as a versioned description
of the wire fields. Peer compatibility requires separate playback tests.
