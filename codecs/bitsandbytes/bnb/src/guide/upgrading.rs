//! Upgrading between `bnb` releases — what changes in your code, newest first.
//!
//! Each section lists what stops compiling, what compiles but behaves differently, and
//! what to write instead. Additions that need no action are at the end of the section.
//! The reasons and measurements behind each change are in the crate's `DESIGN.md`.
//!
//! # 0.12 → 0.13
//!
//! `#[bitfield]` and `#[bitflags]` now reject generic parameters and `where`
//! clauses. Earlier versions discarded them when replacing the declaration
//! with integer storage. Remove unused parameters and bounds from the packed
//! declaration. Put any generic behavior on an enclosing type or function.
//!
//! ## Generated methods and wire behavior
//!
//! Encoding now resolves context in wire declaration order. A later stored field no
//! longer replaces external context used by an earlier child. Such a type now requires
//! `to_bytes_with(TypeCtx::new(...))` where it previously generated an incorrect
//! context-free `to_bytes()`. Conversely, a closure parameter or local binding that
//! merely shares a context name no longer forces `to_bytes_with`; call `to_bytes()`.
//!
//! Context, selector and length-source lookups also treat raw and plain spellings as
//! one Rust name. A raw local that previously forced encoding context now correctly
//! keeps a plain `to_bytes()`. Genuine keyword identifiers still use raw syntax.
//! Imports and conditional bindings are checked conservatively for external context.
//! Qualified value paths avoid unnecessary encoding context when an import only hides
//! a decode-context name. Keep names of temporary fields distinct from local
//! imports and conditionally compiled bindings in canonical calculations.
//! The macro cannot inspect arbitrary imports or evaluate consumer features.
//!
//! This can change the generated encode methods even though the runtime API snapshot
//! remains unchanged. Decode and re-encode with the same external context to preserve
//! the original bytes. See the [context guide](super::bin_codec).
//!
//! Nonempty counted collections whose elements emit no bits now fail with
//! [`NoProgress`](crate::ErrorKind::NoProgress), matching the counted decoder. Empty
//! collections still encode normally.
//!
//! `BinCodec::with_max_frame` restricts decoding to the first frame's byte
//! budget even if a read includes more data. An incomplete frame at the cap
//! reports `BufferFull`. A malformed region fully inside the cap keeps its
//! codec error, including at EOF.
//!
//! ## Additions
//!
//! - Rename or omit [builder setters](super::builders) with `setter = "name"`
//!   or `skip_setter`. Use `validate_counts` for checked construction.
//! - Use `#[brw(size_prefix = P)]` for byte lengths and `count_prefix` for
//!   element counts. Handwritten codecs can use [prefixed](crate::codecs::prefixed)
//!   list helpers.
//! - [`BitWriter::from_bytes`](crate::BitWriter::from_bytes) continues after a
//!   whole-byte prefix and reuses its allocation.
//!
//! # 0.11 → 0.12
//!
//! | 0.11 builder declaration | 0.12 builder declaration |
//! |---|---|
//! | Plain struct with `#[derive(BitsBuilder)]` | `#[derive(bnb::Builder)]` |
//! | Packed bitfield with `BitsBuilder` in its derives | Put `#[builder]` below `#[bitfield(...)]` and remove the builder derive |
//! | `#[builder_assemble]` | `#[builder(custom_build)]` |
//! | `#[builder_assemble(derive(Debug))]` | `#[builder(custom_build, derive(Debug))]` |
//! | `#[builder_assemble(error = E)]` | `#[builder(error = E)]` |
//!
//! Named `#[bin]` structs still generate ordinary builders automatically. Consumers
//! that rename the dependency can import `Builder` from their crate alias.
//! See the [builder guide](super::builders) for stateful builders and custom finishes.
//!
//! # 0.10 → 0.11
//!
//! One thing changes: the error types. A failure the crate raises itself now has a variant
//! of its own, where before nearly all of them arrived as `Convert` with a message to read.
//!
//! ## Changes the compiler tells you about
//!
//! **`BadMagic` and `Convert` hold a value, not named fields.**
//!
//! | Before | After |
//! |---|---|
//! | `ErrorKind::BadMagic { expected, found }` | `ErrorKind::BadMagic(m)`, then `m.expected()` and `m.found()` |
//! | `ErrorKind::BadMagic { expected: 0xCAFE, found: 0 }` | `ErrorKind::BadMagic(MagicMismatch::new(0xCAFE, 0))` |
//! | `ErrorKind::BadMagic { .. }` | `ErrorKind::BadMagic(_)` |
//! | `ErrorKind::Convert { message }` | `ErrorKind::Convert(c)`, then `c.message()` |
//! | `ErrorKind::Convert { .. }` | `ErrorKind::Convert(_)` |
//!
//! [`MagicMismatch::expected`](crate::MagicMismatch::expected) and
//! [`found`](crate::MagicMismatch::found) return an `Option<`[`MagicValue`](crate::MagicValue)`>`:
//! a number, or the bytes of a byte-string magic. A side that was not kept is `None`: what
//! a byte-string magic read, and what a numeric magic expected when either value needs
//! more than 64 bits.
//!
//! **`BitError::convert("…".into(), at)` is ambiguous.** [`BitError::convert`](crate::BitError::convert)
//! takes a `&'static str` as it is (the text is not copied) or a `String`, so the `.into()` no longer
//! says which. Drop it. `format!(…)`, `e.to_string()` and `String::from(…)` compile as before.
//!
//! ## Changes the compiler does not tell you about
//!
//! **A match on `Convert` no longer catches the crate's own failures.** If your code treats
//! `ErrorKind::Convert(_)` as "the value was rejected", these now arrive as their own kinds:
//!
//! | The failure | 0.10 | 0.11 |
//! |---|---|---|
//! | a `#[br(assert(...))]` that does not hold | `Convert` | [`AssertFailed { message }`](crate::ErrorKind::AssertFailed) |
//! | a collection too long for its `count_prefix`, `WireLen` or string length prefix | `Convert` | [`CountOutOfRange { count, bits }`](crate::ErrorKind::CountOutOfRange) |
//! | a `count` expression that no `usize` holds | `Convert` | `CountOutOfRange` with `count: usize::MAX`, `bits: usize::BITS` |
//! | a `WidthError` (`UInt::try_new`, `try_from`) propagated with `?` | `Convert` | [`ValueOutOfRange { bits }`](crate::ErrorKind::ValueOutOfRange) |
//! | invalid UTF-8 in a string codec | `Convert` | [`InvalidUtf8 { valid_up_to }`](crate::ErrorKind::InvalidUtf8) |
//! | a LEB128 value that overflows its type or never ends | `Convert` | [`VarintOverflow { bits }`](crate::ErrorKind::VarintOverflow) |
//! | a NUL inside a NUL-terminated string at encode | `Convert` | [`EmbeddedNul { index }`](crate::ErrorKind::EmbeddedNul) |
//! | a `WireLen::Auto` with nothing to derive it | `Convert` | [`UnresolvedWireLen`](crate::ErrorKind::UnresolvedWireLen) |
//! | an enum's prefix or a variant's own magic that does not match | `Convert` | [`BadMagic`](crate::ErrorKind::BadMagic) |
//! | a `seek` offset that no `usize` holds | `Convert` | [`PositionOverflow`](crate::ErrorKind::PositionOverflow) |
//!
//! `Convert` is now only what your own code raised: a `try_map` or `try_wire` that returned
//! an error, or a `parse_with`/`write_with` function or codec that called `BitError::convert`.
//!
//! **An enum's magic mismatch is reported where the magic starts.** `at` is the bit the
//! prefix or the variant's magic begins at; 0.10 gave the bit after it. For a two-byte
//! prefix at the start of the input that is `at: 0`, where 0.10 said 16.
//!
//! **Error text changed** for every row above (it no longer begins `conversion failed:`),
//! and an assert without a message reports the condition in backticks. Some say less
//! than they did: a propagated `WidthError` no longer prints the value or says that it
//! was negative, and invalid UTF-8 gives how many bytes were valid in place of the
//! standard library's sentence. Code that searched a message for a word should match the
//! kind, or a tag (below).
//!
//! **A `BitError` is 56 bytes, down from 80**, on a 64-bit target, and is aligned to 8
//! bytes, not 16.
//!
//! ## Additions
//!
//! **A tag on your own conversion errors.** To tell one of your codec's failures from
//! another without reading its message, attach a constant where you raise it and compare
//! that. Prefix it with your crate's name so that it cannot collide with another codec's:
//!
//! ```
//! use bnb::BitError;
//!
//! pub const POINTER_LOOP: &str = "dns.pointer_loop";
//!
//! fn follow(hops: u32, at: usize) -> Result<(), BitError> {
//!     if hops > 128 {
//!         return Err(BitError::convert("compression pointer loop", at).with_tag(POINTER_LOOP));
//!     }
//!     Ok(())
//! }
//!
//! let error = follow(129, 96).unwrap_err();
//! assert_eq!(error.tag(), Some(POINTER_LOOP));
//! ```
//!
//! Also new: [`MagicMismatch`](crate::MagicMismatch), [`MagicValue`](crate::MagicValue) and
//! [`Conversion`](crate::Conversion), each of which can be built for a test's expected value.
//!
//! ## Performance
//!
//! Across the crate's probe, decoding valid input and the retry path of an incomplete
//! message each take about 4% fewer instructions than 0.10.1; a literal `assert` message
//! and an enum's prefix or variant magic that does not match no longer allocate. A conversion
//! error of your own costs one allocation with a literal message and two with a formatted
//! one, where 0.10 made one for either.
//!
//! Eight of the probe's 71 shapes take more instructions than before. The largest: a
//! message of two fields wider than 64 bits decoded with `decode_exact` (the probe's DMR
//! frame), 5% more, because the compiler copies the decoded value once more on the way
//! out; a small message read through a `StreamBitReader`, 4% more; and a fixed-layout
//! message that leaves a byte of its region unread (an error path), 6% more. The rest are
//! within 2%.
//!
//! # 0.10.0 → 0.10.1
//!
//! A compatible release: code written for 0.10.0 as documented compiles and decodes the
//! same values. Four things are worth knowing; the additions follow.
//!
//! ## Changes the compiler tells you about
//!
//! **A trait of yours that gives every source a `skip_bytes` method is now ambiguous.**
//! [`Source`](crate::Source) gained [`skip_bytes`](crate::Source::skip_bytes). If you had
//! an extension trait with a method of that name implemented for every `S: Source`, calls
//! to it stop compiling (E0034). Use the crate's method, or call yours by path:
//! `YourTrait::skip_bytes(&mut reader, n)`.
//!
//! ## Changes the compiler does not tell you about
//!
//! **A message nested deeper than [`MAX_DECODE_DEPTH`](crate::MAX_DECODE_DEPTH) levels
//! fails to decode.** A type that contains itself (through a `Vec`, an `Option`, a
//! variant) used to recurse until the stack ran out; it now returns
//! [`ErrorKind::TooDeep`](crate::ErrorKind::TooDeep) at 128 levels. Input nested that deep
//! on purpose needs its own, shallower representation.
//!
//! **`assert`, `calc` and `magic` expressions can run twice for one decode.** A
//! fixed-length message whose fields are each at most eight bits, or whole bytes on a byte
//! boundary, is first decoded from one window of its whole length; if that fails (an
//! `assert` that rejects, a magic that does not match) the fields are decoded again one by
//! one, so that the error is the one 0.10.0 reported. Keep those expressions free of side
//! effects. A field with its own `Drop` may likewise be built and dropped once more.
//!
//! **An unbounded [`BitBuf`](crate::BitBuf) holds consumed bytes for longer.** A push no
//! longer moves the unread backlog down on every call; consumed bytes are reclaimed once
//! there are at least as many of them as unread ones, so the buffer reaches just under
//! twice its backlog in length. A [`bounded`](crate::BitBuf::bounded) buffer still
//! reclaims whenever new bytes would not fit.
//!
//! ## Additions
//!
//! - [`Source::skip_bytes`](crate::Source::skip_bytes): pass over bytes a decoder does not
//!   parse, on any source, also one that cannot seek.
//! - `MessageStream::read_message_with`, `MessageDatagram::recv_message_with`,
//!   `net::read_message_with` and `net::read_message_async_with` (the `net` and `tokio-io`
//!   features): read a `#[bin(read_only)]` message, or one that decodes with `ctx(...)`,
//!   off a transport. The caller states the byte and bit order.
//! - `MessageStream::with_read_scratch` (`net`): how much the stream is asked for at a
//!   time, 4 KiB otherwise.
//! - `#[bin(no_window)]`: for a fixed-length message that mostly arrives in pieces.
//! - `BinCodec::with_max_frame` (`tokio`): refuse a frame longer than a cap.
//!
//! ## Performance
//!
//! Decoding valid input takes about a quarter of the instructions 0.10.0 took across the
//! crate's probe (a 44-byte message from a slice: 507 → 122), and encoding about a third.
//! `StreamBitReader` and `BufSource` ask their reader for whole bytes together instead of
//! one at a time. A `MessageStream` reads a message of 4 KiB or more straight into its
//! buffer, with no read-ahead past it. One case got slower: a large message from a reader
//! that does not implement `read_buf` (most readers outside `std`) costs about 15% to 20%
//! more time, because `std` clears the buffer it lends such a reader.
//!
//! # 0.9 → 0.10
//!
//! ## Changes the compiler tells you about
//!
//! **A writer's scratch must be `Send`.** [`BitWriter::with_scratch`](crate::BitWriter::with_scratch)
//! takes `Box<dyn Any + Send>`, so that a [`BitWriter`](crate::BitWriter) can move to
//! another thread or task. Make the scratch type `Send` (replace an `Rc` with an `Arc`,
//! a `RefCell` with a `Mutex`).
//!
//! **Field directives that cannot both take effect are rejected.** Before, one of the two
//! was silently dropped. The error names the pair and the rewrite; the common ones:
//!
//! | Rejected | Write instead |
//! |---|---|
//! | `if` with `map`, `try_map`, `parse_with` | put the conversion on the inner type; keep `if` on `Option<Inner>` |
//! | `if` with `count` | a plain `Vec` with `count = if cond { n } else { 0 }` |
//! | `if` with `ctx` | read the child in a `parse_with` function that takes the condition |
//! | `count` or `ctx` with `map`, `try_map`, `parse_with` | size the read inside `parse_with`, or read a `temp` field and derive with `br(calc)` |
//! | `bw(calc)` with `bw(map)`, `write_with`, `auto_len` | compute the wire value in `calc`; drop `calc` beside `auto_len` |
//! | `auto_len` with `bw(map)`, `write_with`, `temp` | a plain stored `WireLen<T>` field |
//! | `restore_position` with `bw(map)`, `write_with`, `auto_len`, or on a `temp` field with `bw(calc)` | remove the write-side directive: a peek is never written |
//! | `ignore` or `reserved` with most other directives | keep one |
//! | the same directive twice with different values | keep one (`assert` may repeat) |
//!
//! **A stored `#[bw(calc)]` on an enum variant field is rejected.** An enum has no
//! canonical encode, so the expression would never run. Make the field `temp` (it is then
//! recomputed on every encode), or move the variant's fields into a `#[bin]` struct:
//!
//! ```
//! use bnb::bin;
//!
//! #[bin(big)]
//! #[derive(Debug, PartialEq)]
//! enum Frame {
//!     #[bin(magic = 1u8)]
//!     Data {
//!         #[br(temp)]
//!         #[bw(calc = u8::try_from(body.len()).unwrap())]
//!         len: u8,
//!         #[br(count = len)]
//!         body: Vec<u8>,
//!     },
//! }
//!
//! let frame = Frame::Data { body: vec![7, 8] };
//! assert_eq!(frame.to_bytes().unwrap(), [1, 2, 7, 8]);
//! ```
//!
//! **Container options that were ignored are rejected:** `auto_len(...)` on an enum (put
//! `#[bw(auto_len = …)]` on the variant's `WireLen` field); `big`, `little`, `bytes`,
//! `bits`, `auto_len` and `forward_only` on a wire-mapped struct (they belong on the wire
//! type); `auto_len` and `forward_only` on a `codec` newtype.
//!
//! **Field names that collide with generated items are rejected** with an error on the
//! field, in `#[bitfield]`, `#[bitflags]` and builders (for example a field `new`, or
//! `x` beside `with_x`). They used to fail inside generated code. Rename the field.
//!
//! ## Changes the compiler does not tell you about
//!
//! **`UInt::try_from` evaluates an untyped argument as `i32`.** `u1`..`u127` now convert
//! from every primitive integer, so `u12::try_from(len)` works for a `usize` with no cast.
//! The price is that an integer expression whose type nothing else fixes is no longer
//! inferred to be the backing type: it is a signed `i32`, as in `u64::try_from(..)`. A
//! small literal is unaffected, but `!`, `>>`, `/`, `%` and bit 31 mean something else on
//! a signed value. Give one operand a type:
//!
//! ```
//! use bnb::u12;
//!
//! // 0.9: `u12::try_from(!0 >> 4)` was `Ok(4095)`. In 0.10 the untyped `!0` is `-1_i32`.
//! assert!(u12::try_from(!0 >> 4).is_err());
//! assert_eq!(u12::try_from(!0_u16 >> 4).map(u12::value), Ok(4095));
//!
//! // No cast needed for a length, and nothing is truncated.
//! let len: usize = 65_541;
//! assert!(u12::try_from(len).is_err());
//! ```
//!
//! A bare literal of 2³¹ or more (`u48::try_from(0x1_0000_0000)`) is caught by the
//! compiler's `overflowing_literals` lint: suffix it (`0x1_0000_0000_u64`).
//!
//! **`decode_all` and `decode_iter` report a message that does not advance.** A message
//! that decodes without ending past where it started (a zero-width type, or a backward
//! `seek`) is [`ErrorKind::NoProgress`](crate::ErrorKind::NoProgress). A backward seek used
//! to loop forever; a zero-width type used to end the walk silently, dropping the unread
//! bytes.
//!
//! **`auto_len = bytes(x)` measures `x` as it is written.** The length now honours the
//! source field's own `write_with`, `bw(map)`, `ctx` and `count_prefix`. If a message
//! relied on the old measure (a bare encode of the field's type), its length field changes
//! on the wire; in every case found the old value was simply wrong for the bytes that
//! followed.
//!
//! **Enum variant fields encode like struct fields.** A `#[br(calc)]` variant field is no
//! longer written, `auto_len` resolves on a variant, and `ignore` takes precedence as it
//! does on a struct.
//!
//! **A long-lived `BufSource` (`std`) needs `compact()`.** Its cap bounds the
//! bytes it retains, and it retains every byte until told otherwise, so a loop decoding
//! message after message ends in `BufferFull` once `cap` bytes have gone by. That was
//! already true in 0.9 and is now documented, with the way out:
//!
//! ```
//! use bnb::{BufSource, Source};
//!
//! let wire = [0x12, 0x34, 0x56, 0x78];
//! let mut src = BufSource::with_capacity(&wire[..], 2);
//! assert_eq!(src.read_bits(16).unwrap(), 0x1234);
//! src.compact(); // done with that message: release its bytes
//! assert_eq!(src.read_bits(16).unwrap(), 0x5678);
//! assert_eq!(src.bit_pos(), 32); // positions stay stream-absolute
//! ```
//!
//! After `compact()`, a seek to a position before the retained bytes is
//! [`ErrorKind::NotSeekable`](crate::ErrorKind::NotSeekable). A read interrupted by a
//! signal is retried instead of failing the decode.
//!
//! **Canonical encode is per message.** `to_canonical_bytes`, `to_canonical` and
//! `is_canonical` cover the message's own `reserved` and `calc` fields; a nested message
//! or `Vec` element is written as stored. This is unchanged behaviour, but the docs used
//! to promise more. Canonicalize a child first if it has such fields of its own.
//!
//! ## Additions
//!
//! - `UInt` implements `LowerHex`, `UpperHex`, `Octal` and `Binary`.
//! - [`WidthError`](crate::WidthError) has a `Negative` variant, for a negative source.
//! - `BufSource::compact`.
//! - Variants of a `#[bin]` enum may share a `magic`: `decode` takes the first declared
//!   match and the others are reached with `decode_as_<variant>`.
//! - A `read_only` or `write_only` type no longer needs anything for the other direction.
//! - `bool`, `u8` and other field types written through a `macro_rules!` type fragment
//!   are recognised.
//!
//! ## Performance
//!
//! No action needed. Unaligned and sub-byte fields decode two to seven times faster,
//! byte-aligned decode about a quarter faster, a fixed-length message encodes with one
//! allocation, and byte-aligned `Vec<u16>`/`u32`/`u64`/`u128` runs convert in one pass. A
//! `MessageStream` now holds a 4 KiB read scratch for its whole life and, from 0.10.1, up
//! to 4 KiB more once it has written a message (the buffer it encodes into).
