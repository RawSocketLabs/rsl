# application/rtp

Real-time Transport Protocol, [RFC 3550](https://www.rfc-editor.org/rfc/rfc3550).
The refcheck protocol name is `rtp`.

> Canonical agent guide. `CLAUDE.md` links here. The [workspace](../../../AGENTS.md)
> and [protocol](../../AGENTS.md) guides also apply.

## Status and scope

The crate reads and writes complete RTP data packets with one marker bit.
[`Mp2t`](src/mp2t.rs) maps MPEG transport bytes under RFC 2250 §2
and RFC 3551 §6. [`Sender`](src/sender.rs) commits the sequence and
report counters only when the caller confirms transmission.
Use `Sender::prepare_payload` when the caller has already framed one complete payload.
[`Sender::report`](src/report.rs) writes a compound SR, SDES CNAME and
optional BYE for an active sender with no reception blocks (RFC 3550 §6).
[`AacHbr`](src/aac.rs) frames one complete raw AAC access unit per packet
(RFC 3640 §§3.1, 3.3.6). `read_single` checks that subset only.
[`H264::read`](src/h264.rs) checks single NAL, STAP-A and FU-A in RFC 6184 mode 1.
[`Sender::h264`](src/h264/send.rs) prepares singles and FU-A. Only `Prepared::sent`
advances the fragmentation cursor. No decoding or interleaving is involved.
[`H264Assembler`](src/h264/assemble.rs) receives one ordered stream and
returns only complete NAL units within the caller's limit. It has no jitter buffer.
The crate is `no_std + alloc`, forbids unsafe code and has no features, socket,
timer, random generator, packet injection or session manager. Callers separate
media and control traffic and supply packet boundaries.

## Entry points

- [`Packet::decode`](src/lib.rs) borrows all variable data. Retain representable
  values and exact padding for inspection and copying. `check_v2` is a
  separate check, independent of any one payload's format or clock.
- `Header::new` and `Packet::new` start with version 2 and no optional fields.
  The header values are public. `Packet::write` reuses the caller's storage.
- [Wire layout](src/wire.rs) uses bnb for the fixed header, flags and
  extension prefix. The source list stays in network order until iterated.
- Use `stds show rfc3550 5` for the packet layout, `4` for padding, and
  §12 for reserved payload types and Appendix A.1 for initial validity checks. The standard is pinned in
  the workspace catalog. Keep downloaded copies outside the checkout.

## Tests

`cargo test -p rtp` runs the public example, [fixed packet
vectors](tests/contract.rs), and [truncation, limits and round trips](tests/adversarial.rs).
[AAC tests](tests/aac.rs) check every representable frame size, retry and invalid headers.
[MP2T tests](tests/mp2t.rs) cover datagram budgets, clock jumps, abandoned
attempts and wraparound. [Control tests](tests/report.rs) exercise the
clock conversions, compound lengths and in-flight counts. [H.264 tests](tests/h264.rs)
cover aggregation, failure, retry and fragmentation budgets. [Reassembly tests](tests/assembly.rs)
cover gaps, restarts, size limits and sender round trips. Keep the codec
independent of I/O and host byte order.
