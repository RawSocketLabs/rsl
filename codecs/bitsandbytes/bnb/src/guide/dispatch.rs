//! `#[bin]` on an enum — tagged-union dispatch.
//!
//! A protocol union picks one of several payloads. `#[bin]` on an enum expresses that
//! with two **orthogonal** concepts:
//!
//! - **`magic`** — a wire constant that is *read and written*: a byte string (`b"IHDR"`)
//!   or a width-suffixed unsigned integer (`0x01u16`). It is the discriminant under
//!   *magic dispatch*, or a verified signature on a tag-variant.
//! - **`tag`** — a read-only **selector** taken from `ctx`. It picks the variant but is
//!   **never** on the wire.
//!
//! `#[catch_all]` preserves an unknown discriminant (dual-use); without one, a magic enum
//! is a *closed set* and an unknown discriminant is a decode error.
//! Closed misses use [`ErrorKind::NoMatchingVariant`](crate::ErrorKind::NoMatchingVariant);
//! [`BitError::dispatch_error_for`](crate::BitError::dispatch_error_for) checks the actual
//! originating enum. See [typed error handling](super::errors#closed-enum-diagnostics-without-reparsing-input).
//!
//! A tagged-union enum encodes **verbatim** — the canonical/`validate`
//! surface that a [`#[bin]` struct](super::bin_codec#two-encode-forms-verbatim-vs-canonical)
//! gets for a `reserved`/`calc` field is **struct-only**. Those are properties of a concrete
//! record; for a union they belong to whichever variant payload is selected (each variant is
//! itself a `#[bin]`-style record), not to the dispatch. So canonicalize / validate the
//! payload type, then dispatch.
//!
//! # Magic dispatch — the discriminant is on the wire
//!
//! With no `tag`, each variant's `magic` is its discriminant: decode reads it once and
//! matches; encode writes it. Variants may be unit, tuple, or named.
//!
//! ```
//! use bnb::bin;
//!
//! #[bin(big)]
//! #[derive(Debug, PartialEq)]
//! enum Rdata {
//!     #[bin(magic = 1u16)] A(u32),
//!     #[bin(magic = 2u16)] Port { lo: u8, hi: u8 },
//!     #[bin(magic = 0u16)] Ping,
//!     #[catch_all]
//!     Other { magic: u16, #[br(count = 2)] raw: Vec<u8> }, // captures an unknown magic
//! }
//!
//! assert_eq!(Rdata::A(0x0808_0808).to_bytes().unwrap(), [0x00, 0x01, 8, 8, 8, 8]);
//! assert_eq!(Rdata::decode_exact(&[0x00, 0x09, 0xAA, 0xBB]).unwrap(),
//!            Rdata::Other { magic: 9, raw: vec![0xAA, 0xBB] });
//! assert_eq!(Rdata::A(0).magic(), 1); // the `magic()` accessor
//! ```
//!
//! Variants may share a `magic`, with the same fields or different ones: a request and a
//! response with one wire form, told apart by direction. `decode` takes the first declared
//! variant that matches; the others are reached with `decode_as_<variant>`, and each
//! encodes its own bytes.
//!
//! Byte-string magics work the same way — the natural fit for PNG/RIFF-style signatures:
//!
//! ```
//! use bnb::bin;
//!
//! #[bin(big)]
//! #[derive(Debug, PartialEq)]
//! enum Chunk {
//!     #[bin(magic = b"IHDR")] Header { width: u16, height: u16 },
//!     #[bin(magic = b"IDAT")] Data(u8),
//!     #[catch_all] Other { magic: [u8; 4], #[br(count = 1)] rest: Vec<u8> },
//! }
//!
//! let hdr = [b'I', b'H', b'D', b'R', 0x00, 0x10, 0x00, 0x20];
//! assert_eq!(Chunk::decode_exact(&hdr).unwrap(), Chunk::Header { width: 16, height: 32 });
//! assert_eq!(Chunk::Header { width: 16, height: 32 }.to_bytes().unwrap(), hdr);
//! ```
//!
//! A leading enum-level **`magic` prefix** is verified on read and written on encode,
//! once, before dispatch:
//!
//! ```
//! # use bnb::bin;
//! #[bin(big, magic = b"BNB")]
//! #[derive(Debug, PartialEq)]
//! enum Pre { #[bin(magic = 1u8)] A(u16), #[bin(magic = 2u8)] B }
//!
//! assert_eq!(Pre::A(0xCAFE).to_bytes().unwrap(), [b'B', b'N', b'B', 0x01, 0xCA, 0xFE]);
//! assert!(Pre::decode_exact(&[b'X', b'N', b'B', 0x01, 0, 0]).is_err()); // bad prefix
//! ```
//!
//! # Tag dispatch — a read-only selector, nothing on the wire
//!
//! Declare a selector with `tag = <ctx-param>` and give each variant `#[bin(tag = V)]`.
//! The enum reads/writes **no** discriminant; the parent passes the selector down with
//! `#[br(ctx { … })]`, and `tag()` recovers it (driving a no-drift `calc`).
//!
//! ```
//! use bnb::bin;
//!
//! #[bin(big, ctx(kind: u16), tag = kind)]
//! #[derive(Debug, PartialEq)]
//! enum Body {
//!     #[bin(tag = 1)] Login(u32),
//!     #[bin(tag = 2)] Data { n: u8 },
//! }
//!
//! #[bin(big)]
//! #[derive(Debug, PartialEq)]
//! struct Packet {
//!     #[br(temp)]
//!     #[bw(calc = self.body.tag())] // recompute the tag from the chosen variant
//!     kind: u16,
//!     #[br(ctx { kind })]
//!     body: Body,
//! }
//!
//! let p = Packet { body: Body::Data { n: 7 } };
//! assert_eq!(p.to_bytes().unwrap(), [0x00, 0x02, 0x07]); // tag 2 then the payload
//! assert_eq!(Packet::decode_exact(&[0x00, 0x02, 0x07]).unwrap(), p);
//! ```
//!
//! # Composing `tag` + `magic`
//!
//! The two stack: the `tag` selects the variant, then its `magic` is a **signature** —
//! verified on read, written on encode (it *is* on the wire; the tag is not).
//!
//! ```
//! # use bnb::bin;
//! #[bin(big, ctx(kind: u8), tag = kind)]
//! #[derive(Debug, PartialEq)]
//! enum Msg {
//!     #[bin(tag = 1, magic = b"LI")] Login(u32), // verify "LI" after the tag picks it
//!     #[bin(tag = 2)] Ping,                       // no signature
//! }
//!
//! let li = [b'L', b'I', 0xAA, 0xBB, 0xCC, 0xDD];
//! assert_eq!(Msg::decode_with_exact(&li, MsgCtx { kind: 1 }).unwrap(), Msg::Login(0xAABB_CCDD));
//! assert!(Msg::decode_with_exact(&[b'X', b'X', 0, 0, 0, 0], MsgCtx { kind: 1 }).is_err());
//! ```
//!
//! # Named tags — all context conditions must match
//!
//! Use `tag(name = value, ...)` to select on several already-parsed fields.
//! Conditions use typed constant equality, in any order. A variant may leave a
//! context parameter out, and then matches any value of it (see *Wildcard
//! conditions* below); when every variant names every parameter, the first
//! matching variant wins.
//! Integer literals are converted to their context type at compile time, with
//! a round-trip assertion rejecting narrowing, including through `uN` aliases.
//! That conversion needs a `Bits` type named directly (`u8`, `u6`, a `BitEnum`):
//! for a `type` alias of a primitive, a signed integer or `usize`, parenthesize the
//! value (`code = (7)`): it is then type-checked as a constant of the declared type,
//! so an out-of-range value is still a compile error (`as` would truncate silently).
//! Other values must be constant expressions of the declared context type.
//!
//! ```
//! use bnb::{bin, u2, u6};
//! #[bin(ctx(fid: u8, code: u6))]
//! enum Body {
//!     #[bin(tag(fid = 0x00, code = 0x07))]
//!     Standard(u8),
//!     #[catch_all]
//!     Unknown { fid: u8, code: u6, raw: u8 },
//! }
//! #[bin]
//! struct Packet {
//!     flags: u2,
//!     #[br(temp)]
//!     #[bw(calc = self.body.code())]
//!     opcode: u6,
//!     #[br(temp)]
//!     #[bw(calc = self.body.fid())]
//!     feature_set_id: u8,
//!     #[br(ctx { fid = feature_set_id, code = opcode })]
//!     body: Body,
//! }
//! let bytes = [0xc7, 0x10, 0xab];
//! let packet = Packet::decode_exact(&bytes).unwrap();
//! assert_eq!(packet.body.fid(), 0x10);
//! assert_eq!(packet.body.code(), u6::new(0x07));
//! assert_eq!(packet.to_bytes().unwrap(), bytes);
//! ```
//!
//! The catch-all must have named fields for each selector; these capture context
//! without consuming or emitting wire bits, regardless of field order. Codec
//! directives on captured fields are rejected. Other fields encode normally.
//! Without a typed fallback, each selector gets a same-named accessor
//! (`pub fn fid(&self)`); a user method of the same name on the enum is a compile
//! error, so rename the context parameter if one clashes. Additional
//! context parameters may serve payload decoding but receive no accessor.
//! Named tags cannot mix with legacy `tag =` or per-variant `magic`; an enum-level
//! magic prefix remains supported. A typed fallback has no selector accessors.
//!
//! ## Wildcard conditions
//!
//! A protocol whose codes mostly mean the same in every context, with a few that
//! differ, tags the shared variants on the code alone and the colliding ones on
//! both values. The variant that names more conditions is tested first, so the
//! specific variants win wherever both match; among variants that name the same
//! number, source order decides. The sets of parameters the variants name must
//! nest: `{code}` beside `{channel, code}` is fine, but `{channel}` beside `{code}`
//! is a compile error, because neither is more specific.
//!
//! ```
//! use bnb::{BitEnum, bin, u1, u6};
//! #[derive(BitEnum, Clone, Copy, Debug, PartialEq, Eq)]
//! #[bit_enum(u1)]
//! enum Channel { Traffic, Control }
//!
//! #[bin(ctx(channel: Channel, code: u6))]
//! #[derive(Debug, PartialEq)]
//! enum Body {
//!     #[bin(tag(code = 0x04))] // the same message on either channel
//!     Assignment(u8),
//!     #[bin(tag(channel = Channel::Traffic, code = 0x01))]
//!     Call(u8),
//!     #[bin(tag(channel = Channel::Control, code = 0x01))]
//!     CallResponse(u8),
//!     #[catch_all]
//!     Unknown { channel: Channel, code: u6, raw: u8 },
//! }
//! let ctx = |channel, code| BodyCtx { channel, code: u6::new(code) };
//! let shared = Body::decode_with_exact(&[7], ctx(Channel::Control, 0x04)).unwrap();
//! assert_eq!(shared, Body::Assignment(7));
//! assert_eq!(shared.channel(), None); // matched any channel
//! assert_eq!(shared.code(), u6::new(0x04));
//! let response = Body::decode_with_exact(&[7], ctx(Channel::Control, 0x01)).unwrap();
//! assert_eq!(response, Body::CallResponse(7));
//! assert_eq!(response.channel(), Some(Channel::Control));
//! ```
//!
//! A parameter that some variant leaves out gets an `Option` accessor: `None` for
//! the variants that match any value, `Some` for the rest and for the catch-all.
//! Parameters every variant names keep a plain accessor, so an enum without
//! wildcards keeps its accessors. Adding the first wildcard variant to an existing
//! enum turns that parameter's accessor into an `Option`, which breaks a parent
//! that derives the field from it with `calc`. A parent cannot round-trip a
//! wildcard variant through a field it derives: whatever value it writes may decode
//! as a more specific variant. Store such a field in the parent instead, as a
//! protocol whose channel comes from the carrier already does.
//!
//! The macro cannot compare typed values, so two variants with the same
//! conditions, or a wildcard variant that more specific variants cover entirely,
//! compile silently and the shadowed one is never decoded.
//!
//! Context aliases accept identifiers: `child_name = parent_name`; shorthand
//! `name` remains supported. Encoding resolves the source against stored parent
//! fields or local temporary/context parameters, just like shorthand arguments.
//!
//! # Variable-width magics and a typed fallback
//!
//! Byte-string magics may differ in length: dispatch probes in declaration order,
//! restores mismatches, and retains the winner's consumption (so it needs a seekable
//! source). Incremental matching prefixes wait for more input; finite EOF rules out
//! incomplete candidates. A variant with
//! **no** `tag`/`magic` is a *typed fallback*, parsed when nothing matched; use a
//! fallback **or** a `#[catch_all]` (which here reads from the unconsumed position), not
//! both. Where nothing matches, the unmatched bytes are still there to read.
//!
//! ```
//! use bnb::bin;
//!
//! #[bin(big)]
//! #[derive(Debug, PartialEq)]
//! enum Frame {
//!     #[bin(magic = b"LOGIN")] Login { user: u32 }, // 5-byte magic
//!     #[bin(magic = b"BYE")]   Bye,                  // 3-byte magic
//!     Raw { len: u8, #[br(count = len)] body: Vec<u8> }, // typed fallback
//! }
//!
//! assert_eq!(Frame::decode_exact(b"BYE").unwrap(), Frame::Bye);
//! assert_eq!(Frame::decode_exact(&[0x02, 0xAA, 0xBB]).unwrap(),
//!            Frame::Raw { len: 2, body: vec![0xAA, 0xBB] });
//! ```
//!
//! # Hybrid: `tag` priority, then `magic`
//!
//! One enum can mix both — the selector picks a tag variant first, and an **unmatched**
//! selector falls through to magic dispatch:
//!
//! ```
//! use bnb::bin;
//!
//! #[bin(big, ctx(kind: u8), tag = kind)]
//! #[derive(Debug, PartialEq)]
//! enum Packet {
//!     #[bin(tag = 1)]          Known(u16),          // chosen by kind == 1
//!     #[bin(magic = b"EXT")]   Extended { sub: u8 }, // else matched by wire magic
//!     #[catch_all]             Other { magic: [u8; 3], #[br(count = 1)] rest: Vec<u8> },
//! }
//!
//! assert_eq!(Packet::decode_with_exact(&[0xAB, 0xCD], PacketCtx { kind: 1 }).unwrap(),
//!            Packet::Known(0xABCD));
//! assert_eq!(Packet::decode_with_exact(b"EXT\x05", PacketCtx { kind: 9 }).unwrap(),
//!            Packet::Extended { sub: 5 });
//! ```
//!
//! # Decode helpers
//!
//! Beyond the usual entry points, a dispatched enum gets:
//!
//! - **`decode_as_<variant>(bytes)`** — parse the bytes *as one explicit variant* (its
//!   magic, if any, then its payload), bypassing dispatch. Handy when the variant is
//!   known out of band, and for tests. (A `ctx` enum takes the context too.)
//! - **`peek_variant(bytes) -> <Name>Kind`** (magic dispatch) — identify *which* variant
//!   the bytes are, from the wire magic, **without** parsing the payload — for routing.
//! - **`decode_tagged(selector, bytes)`** (tag dispatch) — feed the selector directly.
//!
//! ```
//! # use bnb::bin;
//! #[bin(big)]
//! #[derive(Debug, PartialEq)]
//! enum Op {
//!     #[bin(magic = 1u8)] Get(u16),
//!     #[bin(magic = 2u8)] Set { key: u8, val: u8 },
//! }
//!
//! assert_eq!(Op::peek_variant(&[0x02, 9, 9]).unwrap(), OpKind::Set);
//! assert_eq!(Op::decode_as_get(&[0x01, 0xAB, 0xCD]).unwrap(), Op::Get(0xABCD));
//! ```
//!
//! # Notes
//!
//! - **`magic` values are literals**: a byte string, or a width-suffixed unsigned integer
//!   (`1u16`, `0xCAu8`). Sub-byte and non-literal magics are rejected so the wire width is
//!   always unambiguous. Variable-width / fallback dispatch needs **byte-string** magics
//!   (so an unmatched discriminant can be re-read).
//! - A single-read `#[catch_all]` stores the discriminant in its first field (the captured
//!   magic, or the selector under tag dispatch) so it can round-trip. On the peek path
//!   (variable width / fallback) the magic stays in the catch-all's own fields instead.
//! - Variant fields support the full directive grammar (`count`, `if`, `map`, `ctx`,
//!   `temp`/`calc`, `parse_with`, …), so a catch-all can read its own length and recompute
//!   it on encode.
//! - `tag()` / `magic()` return the variant's discriminant — generated only when there is a
//!   single one to report (so not for variable-width magic, a typed fallback, or a hybrid);
//!   `peek_variant` likewise needs an on-wire magic (so not under tag/hybrid dispatch).
//! - With overlapping byte-string magics, declaration order decides: the first variant
//!   whose magic matches wins. Declare the **longer** magic first — a magic that is a
//!   prefix of a later one shadows it. A fallback must not begin like a magic.
//! - Failed uniform-width magic dispatch reports the already-read integer or bytes.
//!   Variable-width probes and arbitrary context tags report no observed value; this
//!   absence is not an incomplete-input signal. Hybrid misses identify `TagOrMagic`
//!   and report only the final wire magic. No selector conversions or new trait bounds
//!   are introduced. Generic `#[bin]` enums remain unsupported.
