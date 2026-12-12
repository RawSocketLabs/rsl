# protocols — design

**Status:** rev 2 — the conventions and 11 protocol crates on `bnb` (stages in
[`AGENTS.md`](AGENTS.md#crate-status)); see [`ROADMAP.md`](ROADMAP.md).

## §1 What and why

A workspace of typed, from-scratch protocol codecs — the compiled, dual-use answer to
Scapy/Impacket. Network protocols follow OSI-layer directories; kernel/userspace protocols that
do not belong to the OSI model live under `system/`. Two goals in tension, both served: **learn
the protocols deeply** (the types mirror the RFC wire format exactly) and **ship fast tooling**
(real encoders/decoders, not inspection scripts).

**Non-goals.** Not a packet-capture framework (that's the raw-I/O layer's job: `rawsock`, a
sibling workspace crate in `transports/rawsock`). Not a compliance *enforcer* (compliance is observed, never imposed — see the dual-use
invariant). Not a serde data model (the wire format is bit-exact; serde has no bit widths or byte
order — same conclusion bnb reached).

## Wire builders

Protocol wire builders expose `build()` for checked construction and
`build_as_specified()` to preserve supplied wire fields. Both resolve missing fields
and enforce the constraints of their output type, including length-prefix limits.
Checks that need an enclosing message or a live connection belong at that boundary.
When the same checks apply, both methods use the same implementation.

The `protocol-wire-builders` crate provides the inherent method for field builders.
DNS supplies its own method for names because preserving the spelling produces an
`EncodedName` that can still need message context. bitsandbytes owns field assembly
and typed validation. Binary and text wire builders follow the same contract.
Client and server configuration builders and incremental decoders have their own
completion semantics.

## §2 Why per-protocol crates

Each protocol is independently versioned and independently useful: a consumer wanting only DNS
pulls only `dns`, not a monolith. The OSI-layer directory structure (`link/network/transport/
session/application`) makes the dependency direction legible (lower layers don't depend on higher
ones) and mirrors how network protocols actually stack. The parallel `system/` category keeps
local protocols such as Linux Netlink visible without misclassifying them as an OSI layer.
Cross-cutting concerns stay out of the protocol crates so they are independently useful too:
rawsock (`transports/rawsock`) and bnb (`codecs/bitsandbytes`) are sibling workspace crates;
refcheck stays external.

## §3 Why `bnb` as the codec

`bnb` (bitsandbytes) is an owned, bit-aware binary codec purpose-built to collapse the
`binrw` + `bitbybit`/`modular-bitfield` + `num_enum` + `arbitrary-int` stack the predecessor
workspace used into one macro family: `#[bin]` (whole-message), `#[bitfield]`, `#[derive(BitEnum)]`,
`#[bitflags]`, plus `parse_with`/`write_with` and `#[bin(codec = …)]` newtypes for custom shapes.
It shares this workspace's **dual-use doctrine at the codec level** — permissive decode, encode
refuses only the physically unencodable — so the codec and the protocol layer pull in the same
direction. Developing bnb in the same workspace lets protocol needs drive its features before its 1.0
(co-evolution).

## §4 The dual-use contract

The load-bearing invariant, stated once here and enforced everywhere: **compliant defaults, open
escape hatch.** Builders default to RFC-correct values but leave fields `pub`; parsers accept any
representable input (unknowns → `Custom(..)`) and reject only the physically unencodable;
soundness checks live construction-side (`bnb validate`), never in a parser. The full statement
and its rationale are in [`AGENTS.md`](AGENTS.md).

## §5 External-crate boundaries (extraction triggers)

- **`rawsock`** — done: first needed by `udp`'s `inject`; lives in `transports/rawsock`, an
  optional dependency behind each injecting crate's `inject` feature (pure codecs pull no socket
  code).
- **`refcheck`** is extracted and wired **when compliance tracking begins** for a real protocol
  (starting with DNS's RFC 1034/1035 corpus). The `//~` annotation grammar is kept in-source from
  the start (cheap, codec-agnostic) so no re-annotation is needed when the tool arrives.

## §6 Open risks (tracked, not blocking)

- **bnb co-evolution** — bnb is now a workspace member (path dep) in the `rsl` monorepo, so a
  bnb change and its protocol consumers land in one atomic, CI-tested commit; there's no
  cross-repo `main` that can drift out from under protocols.
- **DNS surfaces real bnb gaps** (mutable message-scoped scratch state for name compression;
  overridable stored-length fields) — the co-evolution feature work; tracked in
  [`ROADMAP.md`](ROADMAP.md) and mirrored into bnb's own ROADMAP.
