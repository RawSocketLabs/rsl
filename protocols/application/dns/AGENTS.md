# application/dns

DNS message codec (RFC 1034/1035) on `bnb`. refcheck protocol name: **`dns`**.

> Canonical agent-guidance file; `CLAUDE.md` is a symlink to it. The workspace root
> [`AGENTS.md`](../../../AGENTS.md) and protocol guide [`../../AGENTS.md`](../../AGENTS.md)
> (dual-use philosophy, the codec) also apply.

## Status — codec + resolver client

**Decode** (following name-compression pointers inline) plus **both encode forms**:
`to_bytes` (uncompressed) and `to_compressed_bytes` (RFC 1035 §4.1.4 suffix compression).
The encoder tracks eligible label boundaries in a message-scoped `CompressionDict`. The optional **`client` feature** adds
a synchronous resolver ([`Resolver`], `src/client.rs`) built on bnb's `net`
`MessageDatagram` — **not** `rawsock` (a normal resolver needs no raw sockets; a dual-use
spoofing client is a later, `rawsock`-based concern). `query` sends over **UDP** and
automatically **falls back to TCP** on a truncated (TC) response (RFC 1035 §4.2.2, a 2-byte
length prefix); `query_udp`/`query_tcp` force a single transport.
`exchange_udp` and `exchange_tcp` take a caller-built `&Message` with the same reply checks.
Deferred: EDNS(0), caching.

## Architecture

The wire codec (no I/O); the `client` feature adds `Resolver` in `client.rs`. One module per
wire concept, all `#[bin]`-based:

- `message/header.rs` — the 12-byte header. `State` is a flat `#[bitfield(u16)]` (QR/OPCODE/AA/TC/
  RD/RA/Z/RCODE): the reference crate's sub-byte `OpCode`/`Flags` groupings are **flattened**
  into leaf fields to match the RFC diagram. bnb can nest them as partial-width bitfields
  (`codecs/bitsandbytes/bnb/tests/protocol_shapes.rs`); flat is a choice, not a workaround.
  `Op`/`RCode` are `#[derive(BitEnum)]` with `Other` catch-alls.
- `name/name.rs` and `name/label.rs` — `Name` exposes expanded label octets and retains the original
  wire spelling for inspection. Use `EncodedName` when a pointer still needs message context.
- `name/compression.rs` and `message/wire.rs` — shared policies, eligible suffix boundaries, and the
  layout used by both validation and encoding. RDATA name fields stay literal by default.
  Explicit pointers in NS, CNAME, PTR, MX and SOA are checked at their actual positions.
- `message/question.rs` — `Question` + `QType`/`QClass` (BitEnum + catch-all).
- `record/record.rs` — `Record` + the `RType`/`RClass` registries (BitEnum + catch-all).
- `record/rdata.rs` — `RData`, a `tag`-dispatched (by `rtype`, with `rdlength` as aux ctx) union:
  structured variants for the common types (A/AAAA/NS/CNAME/PTR/SOA/MX/TXT/SRV/CAA/OPT),
  and a `Custom { rtype, bytes }` **catch-all that preserves any other type's raw RDATA**.
- `message/message.rs` and `message/builder.rs` — section decoding, nested validation and binding
  caller-supplied name spellings to fields. Use `build()` for validated construction and
  `build_as_specified()` to retain explicit field choices subject to representation limits.

## The dual-use rule here

Never reject or corrupt representable input. Unknown record types / classes / opcodes are
`Custom`/`Other` (value preserved); unknown RDATA is kept as raw bytes, **not** misparsed
(the reference crate's 36 stubbed `Name`-typed records were a bug — fixed by the `Custom`
fallback). The header section counts and `rdlength` are **`WireLen<u16>`** (bnb): left
`auto()` they derive from their sections/data on encode (so a freshly-built message is
correct with no sync step), but `WireLen::set(n)` pins a count that *disagrees* on purpose
(a forged/malformed frame). A decoded message carries `Set` counts. Expanding a compressed RDATA name recomputes
a length that matched its source spelling. Other explicit lengths remain caller-controlled. The parser never enforces policy.

## Entry points

`Message` (`decode_exact` / `to_bytes` / `assemble` / `query`), `Header`, `Name`,
`Question`, `Record`, `RData`, and the enums `Op`/`RCode`/`RType`/`RClass`/`QType`/`QClass`.
With `--features client`: `Resolver` (`query` / `query_udp` / `query_tcp` / `exchange_udp` / `exchange_tcp`) and `ResolveError`.

## Testing

Four layers, each runnable on its own (`cargo test -p dns <layer>`):

- **`unit`** — inline `mod unit` alongside the implementation: pure type logic, no wire codec (State bit
  packing, enum ⇄ int round-trips, `Name::from_str`/`byte_len`, `RData::txt_strings`).
- **`component`** — inline `mod component` alongside the implementation: a *single* wire type through the
  bnb `Source`/`Sink` seam (`Header`/`Name`/`Record`/`Question` round-trips, `Name` compression
  following, each `RData` variant via `RDataCtx`).
- **`integration`** — `tests/integration.rs`: whole-`Message` **golden wire vectors** carried from
  the reference implementation (the decode-fidelity anchor) — the uncompressed + compressed
  `example.com` packets and an unknown-type raw-RDATA case. Uncompressed round-trips
  byte-identically; a compressed message decodes with names resolved inline (re-encode is
  uncompressed). `tests/accessors.rs` (also `mod integration`) covers `Message`'s typed answer
  accessors (records extracted by `RData` variant; empty answers give empty views).
- **`adversarial`** — `tests/adversarial.rs`: pointer loops/cycles, truncation, oversized
  RDLENGTH, out-of-range pointers, and "decode of arbitrary bytes never panics".

Plus runnable **examples** (`cargo run -p dns --example <name>`): `decode_response` (walk a real
response; unknown types preserved), `build_query` (construct + encode a query), `compress_message`
(`to_compressed_bytes` vs `to_bytes`, and both round-trip), `dual_use_forge` (emit a header whose
count deliberately disagrees with its section). The golden vectors are inline; tests are
self-contained, as in every protocol crate.

**Client** (`--features client`): `src/client.rs` — inline `mod component` drives the resolver's
validation/retry logic against a `MockDatagramSocket` (matching/mismatched/off-path/truncated/
timeout); `tests/client.rs` covers loopback UDP and TCP, caller-built messages and truncation fallback.
Example `resolve` (`cargo run -p dns --features client --example resolve -- example.com`)
is a tiny `dig` against a public resolver.

Run everything: `cargo test -p dns` (add `--features client` for the resolver).

## Scope notes

- `#![deny(missing_docs)]` is on (the bnb `#[bin(ctx(...))]` ctx-field-docs finding is fixed
  upstream).
- Structured RDATA is the **common set** only; DNSSEC/exotic types are `Custom` (raw bytes)
  by design — add structured variants as demand warrants. TXT/OPT keep raw bytes with view
  helpers rather than a full character-string type (a later refinement).
- SRV target bytes, CAA tag/value bytes and opaque RDATA never populate the pointer dictionary.
