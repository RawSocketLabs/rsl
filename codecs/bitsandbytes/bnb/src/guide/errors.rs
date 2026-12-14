//! Errors — position-aware, and the streaming `Incomplete` signal.
//!
//! The codec's error type is [`BitError`](crate::BitError): a [`kind`](crate::ErrorKind),
//! the absolute **bit offset** `at` where it happened, and the **field** being
//! processed when it did (the innermost one wins, like a span). That makes a failure
//! point at the exact place rather than just "parse error".
//!
//! ```
//! use bnb::{bin, ErrorKind};
//!
//! #[bin(big)]
//! #[derive(Debug)]
//! struct Header { a: u16, b: u16 }
//!
//! // Only one byte: reading `a` (needs 16 bits) runs off the end at bit 0.
//! let err = Header::decode_exact(&[0x00]).unwrap_err();
//! assert!(matches!(err.kind, ErrorKind::UnexpectedEof { needed: 16, remaining: 8 }));
//! assert_eq!(err.at, 0);
//! assert_eq!(err.field, Some("a"));        // the field gives the span
//! ```
//!
//! The [`Display`](core::fmt::Display) impl renders all of it:
//!
//! ```
//! # use bnb::bin;
//! # #[bin(big)] #[derive(Debug)] struct Header { a: u16, b: u16 }
//! let err = Header::decode_exact(&[0x00]).unwrap_err();
//! assert_eq!(
//!     err.to_string(),
//!     "unexpected end of input: needed 16 bits, 8 remain at bit 0 (field `a`)",
//! );
//! ```
//!
//! # The variants you'll see
//!
//! [`ErrorKind`](crate::ErrorKind) is non-exhaustive; the common ones:
//!
//! - `UnexpectedEof { needed, remaining }` — ran off the end of a finite slice.
//! - `TrailingBytes { remaining }` — `decode_exact` left whole bytes unconsumed.
//! - `BadMagic(mismatch)` — a `magic` constant didn't match, numeric or byte string;
//!   `mismatch.expected()` and `mismatch.found()` say what was wanted and what was read.
//! - `NoMatchingVariant(details)` — a closed `#[bin]` enum exhausted its dispatch
//!   alternatives. Details identify the enum and, when already read, the discriminator.
//! - `Convert(conversion)` — a conversion of your own failed: a `try_map` / `try_wire`
//!   converter, or a `parse_with` / `write_with` function that raised an error with
//!   `BitError::convert`. It carries a message and, if the code that raised it attached
//!   one, a tag to tell it from your codec's other failures
//!   ([`BitError::with_tag`](crate::BitError::with_tag)).
//! - `AssertFailed { message }` — a `#[br(assert(...))]` guard rejected the value.
//! - `CountOutOfRange { count, bits }` — a collection is too long for the `count_prefix`,
//!   `WireLen` or string length prefix that describes it.
//! - `ValueOutOfRange { bits }` — a `WidthError` from checked construction (`try_new`,
//!   `try_from`) propagated with `?`.
//! - `InvalidUtf8 { valid_up_to }`, `VarintOverflow { bits }`, `EmbeddedNul { index }`,
//!   `UnresolvedWireLen` — the string, LEB128 and `WireLen` codecs' own failures.
//! - `Incomplete { needed }` — a stream ran out mid-message. `BitBuf` and
//!   `Type::decode_prefix` support retry; a direct forward-only read may already have
//!   consumed input.
//! - `IncompleteAtEof { needed }` — a custom codec still requested input in a finite
//!   `BitBuf`/`BinCodec` attempt. Other finite custom-codec entry points must report
//!   their own definitive errors.
//! - `NoProgress` — a streamed message, a counted element, or a message in a
//!   `decode_all`/`decode_iter` slice walk decoded without ending past its start (zero-width,
//!   or a backward `seek`), or an encoded collection element emitted no bits.
//! - `NotSeekable` / `BufferFull` / `TooWide` / `Io` — seek-on-a-stream, buffer cap,
//!   over-128-bit field, and an I/O failure (carrying just the `std::io::ErrorKind`, not
//!   the full `io::Error`). `NotSeekable`/`BufferFull` are exactly what you hit moving from
//!   slices to streams (a `restore_position` on a forward stream; a message larger than a
//!   `BufSource` cap, with `std`). A `BufSource` loop that never calls `compact` also ends in
//!   `BufferFull`, and a seek back before compacted bytes is `NotSeekable`. A message longer
//!   than a `BinCodec::with_max_frame` cap is `BufferFull` too.
//!
//! ```
//! use bnb::{bin, ErrorKind, MagicMismatch};
//!
//! #[bin(big)]
//! #[derive(Debug)]
//! struct One { v: u8 }
//!
//! #[bin(big, magic = 0xCAFEu16)]
//! #[derive(Debug)]
//! struct Framed { v: u8 }
//!
//! // Trailing bytes after a complete message.
//! let err = One::decode_exact(&[0x01, 0x02]).unwrap_err();
//! assert!(matches!(err.kind, ErrorKind::TrailingBytes { remaining: 1 }));
//!
//! // A magic mismatch points at the magic.
//! let err = Framed::decode_exact(&[0x00, 0x00, 0x00]).unwrap_err();
//! assert_eq!(err.kind, ErrorKind::BadMagic(MagicMismatch::new(0xCAFE, 0x0000)));
//! assert_eq!(err.field, Some("magic"));
//! ```
//!
//! # Streaming: `Incomplete` means "retry", not "fail"
//!
//! Buffered attempts return `Incomplete` for physical input shortage, not for a logical
//! region boundary or a custom codec's hard error. Its `needed` is additional **bytes**
//! for the next blocked operation (`UnexpectedEof` uses **bits**). It is not the final
//! frame length. `Some(n > 0)` is a lower bound: appending fewer than `n` bytes cannot
//! produce either success or a terminal error for the same retained prefix, numeric attempt
//! cursor, layout, context, and codec-visible state. Compaction/rebasing invalidates that
//! hint and requires an immediate retry; the whole-message readers handle this internally.
//! Custom/speculative codecs **must** return `None` if
//! they cannot prove that bound. `None`/`Some(0)` mean retry after receiving at least one
//! additional byte. EOF always requires an immediate finite attempt. Overstated custom hints
//! can stall a reader; they are not a memory-safety issue. This is a behavioral change from
//! 0.5's best-effort estimates, so custom codec authors must audit their hints when upgrading.
//! [`is_incomplete`](crate::BitError::is_incomplete) distinguishes retry
//! from a definitive failure. Direct forward readers do not roll back consumed input:
//!
//! ```
//! use bnb::{bin, StreamBitReader};
//!
//! #[bin(big)]
//! #[derive(Debug)]
//! struct Quad { v: u32 }
//!
//! // Only 2 of the 4 needed bytes are available so far.
//! let mut s = StreamBitReader::new(&[0x12, 0x34][..]);
//! let err = Quad::decode(&mut s).unwrap_err();
//! assert!(err.is_incomplete()); // shortage, but the forward source has consumed its prefix
//! // For retryable messages, retain the original input and use BitBuf::try_pull instead.
//! ```
//!
//! # Closed-enum diagnostics without reparsing input
//!
//! Match the **originating type**, not a field name, formatted message, or enum name:
//!
//! ```
//! use bnb::{bin, BitError, DispatchKind, DispatchValue};
//!
//! #[bin(big)]
//! #[derive(Debug)]
//! enum Address {
//!     #[bin(magic = 1u8)] V4([u8; 4]),
//!     #[bin(magic = 4u8)] V6([u8; 16]),
//! }
//!
//! #[derive(Debug)]
//! enum ProtocolError { UnsupportedAddress(u8), Codec(BitError) }
//! impl From<BitError> for ProtocolError {
//!     fn from(error: BitError) -> Self {
//!         let code = error.dispatch_error_for::<Address>()
//!             .and_then(|detail| detail.observed())
//!             .and_then(|value| match value {
//!                 DispatchValue::Integer(code) => u8::try_from(*code).ok(),
//!                 _ => None,
//!             });
//!         match code {
//!             Some(code) => Self::UnsupportedAddress(code),
//!             None => Self::Codec(error),
//!         }
//!     }
//! }
//! fn parse(bytes: &[u8]) -> Result<Address, ProtocolError> {
//!     Ok(Address::decode_exact(bytes)?) // ordinary `?`, no input probe
//! }
//! assert!(matches!(parse(&[0xff]), Err(ProtocolError::UnsupportedAddress(0xff))));
//! let error = Address::decode_exact(&[0xff]).unwrap_err();
//! let detail = error.dispatch_error_for::<Address>().unwrap();
//! assert_eq!(detail.dispatch_kind(), DispatchKind::Magic);
//! assert_eq!((error.at, error.field), (8, Some("magic")));
//! ```
//!
//! [`dispatch_error_for`](crate::BitError::dispatch_error_for) uses Rust type identity;
//! identically named enums in different modules cannot collide. Nested payload errors
//! keep their original type, kind, bit offset, and innermost field. `observed() == None`
//! means **not captured**, not "need more bytes": external tags and variable-width magic
//! probes are not captured. Hybrid tag/magic misses capture the final wire magic only.
//! Fixed-width integers are interpreted in the active layout; byte strings are copied
//! only on terminal failure, bounded by the declared magic width, never the whole frame.
//! Successful dispatch adds no diagnostic allocation, copy, or read. Failure details are
//! boxed; numeric failures allocate one box, fixed-byte failures also own a byte vector.
//!
//! Migration: these terminal misses previously returned `Convert` with an unstructured
//! string. Enum prefix/signature and `decode_as_*` verification failures are `BadMagic`,
//! as struct/field magic checks are. The rendered message drops the
//! `conversion failed:` prefix and appends a captured value as `: 0x…`; match the kind,
//! never the text. Catch-all/fallback success,
//! incremental hints and finite EOF behavior are unchanged. This does not make direct
//! forward-only reads transactional; use retained `BitBuf` attempts for lossless retry.
//!
//! # Construction errors versus codec errors
//!
//! Decoding/encoding yields [`BitError`](crate::BitError). The separate
//! [`WidthError`](crate::WidthError) covers *construction* (`UInt::try_new` and the `TryFrom`
//! impls from every primitive integer: a value too large for the width, or a negative one).
//! A `From<WidthError> for BitError` bridges them, so a construction failure inside
//! a custom `parse_with`/converter can `?`-propagate.
//! [`UnknownDiscriminant`](crate::UnknownDiscriminant) is also construction-only: it
//! belongs to a closed `BitEnum`'s checked integer `TryFrom`, not `#[bin]` dispatch.
//!
//! ```
//! use bnb::{u4, BitError};
//! fn make(raw: u8) -> Result<u4, BitError> {
//!     let v = u4::try_new(raw)?; // construction Error -> BitError via `?`
//!     Ok(v)
//! }
//! assert!(make(3).is_ok());
//! assert!(make(99).is_err());
//! ```
