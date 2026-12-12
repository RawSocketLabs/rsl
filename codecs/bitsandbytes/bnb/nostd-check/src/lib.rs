//! `no_std` compile-and-link smoke test for `bnb` (Option A).
//!
//! Built for a bare-metal target with `bnb`'s `std` feature **off**, this proves
//! the runtime *and* the macro-generated code use only `core` + `alloc` — no
//! accidental `std` linkage. It exercises every generated path that used to emit
//! `::std::…`: a `magic` constant, a `reserved` field (the canonical encode path), a
//! `count`-driven `Vec` payload, a `#[bitfield]`, a closed `BitEnum`'s checked
//! `TryFrom` (the `UnknownDiscriminant`/`String` path), and a `validate` hook (the
//! `BuilderError` message path).
//!
//! Run it (from the rsl workspace root):
//! ```text
//! cargo build --manifest-path codecs/bitsandbytes/bnb/nostd-check/Cargo.toml --target thumbv7em-none-eabi
//! ```
#![no_std]
#![allow(missing_docs)]

extern crate alloc;

use alloc::vec::Vec;
// `renamed_bnb` is `bnb` under a `package = "…"` alias (see Cargo.toml) — proving
// the macro-generated `::renamed_bnb::…` paths resolve via `proc-macro-crate`.
use renamed_bnb::{BitEnum, BitError, NormalizeEnumAliases, bin, bitfield, u4};

/// Both collection prefixes must work with a renamed no_std dependency.
#[bin(big, validate_counts)]
pub struct Lists {
    /// Prefix counts elements.
    #[brw(count_prefix = u8)]
    bytes: Vec<u8>,

    /// Prefix counts encoded bytes.
    #[brw(size_prefix = u16)]
    words: Vec<u16>,
}

/// Packed byte used to exercise generated bitfield accessors without std.
#[bitfield(u8, bits = msb)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Nibbles {
    /// Most significant four bits of the packed byte.
    hi: u4,

    /// Least significant four bits of the packed byte.
    lo: u4,
}

/// Closed discriminator used to exercise checked integer conversion.
#[derive(BitEnum, Clone, Copy, Debug, PartialEq, Eq)]
#[bit_enum(u8, closed)]
#[repr(u8)]
pub enum Kind {
    /// Request discriminator with wire value 1.
    Ping = 1,

    /// Reply discriminator with wire value 2.
    Pong = 2,
}

// magic + reserved + a sub-byte run (so the right-tool guard passes) + a
// count-driven Vec payload.
/// Magic-prefixed frame exercising generated decoding and canonical reserved bits.
#[bin(magic = 0x7Eu8)]
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Frame {
    /// Four-bit tag in the header.
    tag: u4,

    /// Reserved low nibble emitted canonically by the spec-value encoder.
    #[reserved]
    rsv: u4,

    /// Number of payload bytes the decoder must read.
    n: u8,

    /// Counted payload following the header.
    #[br(count = n)]
    data: Vec<u8>,
}

/// Decode a frame from a borrowed byte slice (`core`/`alloc` only).
pub fn parse(bytes: &[u8]) -> Option<Frame> {
    Frame::decode_exact(bytes).ok()
}

/// Incremental retry/EOF through a renamed dependency, including mixed magic codegen.
#[bin(big)]
#[derive(Debug)]
pub enum Incremental {
    /// Two-byte magic AB.
    #[bin(magic = b"AB")]
    Long,

    /// Single-byte magic A, also a prefix of the longer match.
    #[bin(magic = b"A")]
    Short,

    /// Fallback retaining the unmatched byte.
    Raw(u8),
}

pub fn pull_incremental(
    buffer: &mut renamed_bnb::BitBuf,
    eof: bool,
) -> Result<Option<Incremental>, BitError> {
    if eof {
        buffer.pull_eof()
    } else {
        buffer.pull()
    }
}

/// Decode-only frame with a payload length supplied by the caller.
#[bin(read_only, ctx(count: usize))]
pub struct Directional {
    /// Payload read using the external byte count.
    #[br(count = count)]
    bytes: Vec<u8>,
}

pub fn pull_directional(
    buffer: &mut renamed_bnb::BitBuf,
    count: usize,
) -> Result<Directional, BitError> {
    buffer.try_pull_with(renamed_bnb::Layout::default(), DirectionalCtx { count })
}

/// Closed integer and byte-string dispatch errors under a renamed no_std dependency.
#[bin(big)]
#[derive(Debug)]
pub enum ClosedInteger {
    /// Only accepted integer discriminator (1).
    #[bin(magic = 1u8)]
    Known,
}

/// Closed byte-string discriminator used to exercise dispatch diagnostics.
#[bin(big)]
#[derive(Debug)]
pub enum ClosedBytes {
    /// Only accepted byte-string discriminator (OK).
    #[bin(magic = b"OK")]
    Known,
}

/// Compile proof that typed dispatch diagnostics expand under a renamed `no_std`
/// dependency: the captured integer and byte-string discriminators of two misses.
pub fn dispatch_diagnostics() -> [Option<renamed_bnb::DispatchValue>; 2] {
    [
        observed::<ClosedInteger>(ClosedInteger::decode_exact(&[255]).err()),
        observed::<ClosedBytes>(ClosedBytes::peek_variant(b"NO").err()),
    ]
}

/// The discriminator captured by a dispatch miss that originated in enum `T`.
fn observed<T: 'static>(error: Option<BitError>) -> Option<renamed_bnb::DispatchValue> {
    error?.dispatch_error_for::<T>()?.observed().cloned()
}

/// `validate = <path>`: the builder turns the validator's `Display` error into a
/// `BuilderError` message, which must not reach for `std`'s `ToString` prelude.
#[bin(big, validate = Checked::check)]
#[derive(Debug)]
pub struct Checked {
    /// Builder input accepted in the inclusive range 0–3.
    level: u8,
}

impl Checked {
    fn check(&self) -> Result<(), &'static str> {
        if self.level > 3 {
            return Err("level over 3");
        }
        Ok(())
    }
}

pub fn build_checked(level: u8) -> Result<Checked, renamed_bnb::BuilderError> {
    Checked::builder().level(level).build()
}

/// Encode to an owned `Vec<u8>` (alloc).
pub fn build(frame: &Frame) -> Result<Vec<u8>, BitError> {
    frame.to_bytes()
}

/// The spec-value encode path (reserved fields as spec) — exercises the canonical encode path (`to_canonical_bytes`).
pub fn build_spec(frame: &Frame) -> Result<Vec<u8>, BitError> {
    frame.to_canonical_bytes()
}

/// Checked enum conversion — exercises the `UnknownDiscriminant`/`String` path.
pub fn kind_of(value: u8) -> Option<Kind> {
    Kind::try_from(value).ok()
}

/// Bitfield pack round-trip.
pub fn pack(hi: u4, lo: u4) -> u8 {
    Nibbles::new().with_hi(hi).with_lo(lo).to_be_bytes()[0]
}

/// Open discriminator used to check normalization through nested containers.
#[derive(BitEnum, Clone, Copy)]
#[bit_enum(u8)]
#[repr(u8)]
pub enum OpenKind {
    /// Named representation of wire value 2.
    Named = 2,

    /// Carries a raw discriminator, including aliases supplied by a caller.
    #[catch_all]
    Other(u8),
}

/// Builder fixture with nested enum aliases and an independent byte payload.
#[derive(renamed_bnb::Builder)]
pub struct Aliases {
    /// Optional pairs traversed during alias normalization.
    #[builder(setter = "pairs")]
    values: Option<Vec<[OpenKind; 2]>>,

    /// Raw bytes preserved during enum normalization.
    #[builder(default = alloc::vec![1, 2], skip_setter)]
    opaque: Vec<u8>,
}

pub fn normalize_aliases() -> Result<Aliases, renamed_bnb::BuilderError> {
    Aliases::builder()
        .pairs(Some(alloc::vec![[OpenKind::Other(2), OpenKind::Other(99)]]))
        .build()
}

/// Consuming normalization on a moved, non-Clone message under a renamed dependency.
pub fn into_normalized_aliases(value: Aliases) -> Aliases {
    value.into_normalized_enum_aliases()
}
