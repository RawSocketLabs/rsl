//! Field directives that cannot share a field are rejected at the later directive, instead
//! of one of them being silently dropped (or the read and write sides disagreeing).
use bnb::bin;

// `if` reads the `Option`'s inner type with its own codec: the `map` would be dropped.
/// Combines conditional decoding with a field conversion.
#[bin]
struct IfMap {
    /// Selects whether the optional value is present.
    flag: u8,

    /// Optional value with a competing map.
    #[br(if(flag != 0), map = |x: u8| u16::from(x))]
    #[bw(map = |v: &u16| *v as u8)]
    value: Option<u16>,
}

// `calc` writes with the field type's own codec: the `bw(map)` would be dropped.
/// Assigns two different write transformations to the same field.
#[bin]
struct CalcMap {
    /// Calculated value also supplied to a write map.
    #[bw(calc = 1, map = |v: &u8| *v + 1)]
    len: u8,
}

// A `temp` field is not stored, so without a `calc` the reserved value stands in for
// nothing. (With one it is accepted: `tests/bin_reserved.rs`.)
/// Declares a reserved field that would disappear from the stored value.
#[bin(read_only)]
struct TempReserved {
    /// Reserved byte marked temporary.
    #[reserved]
    #[br(temp)]
    pad: u8,
}

// An ignored field is neither read nor written: the `count` would never run.
/// Requests collection reads from a field excluded from wire I/O.
#[bin]
struct IgnoreCount {
    /// Requested number of elements.
    n: u8,

    /// Ignored collection with an explicit read count.
    #[brw(ignore)]
    #[br(count = n)]
    cache: Vec<u8>,
}

// A mapped field is read by its closure's wire type: the `count` would be dropped.
/// Combines element counting with a whole-value mapping.
#[bin]
struct CountMap {
    /// Requested number of elements.
    n: u8,

    /// Vector with both count and map directives.
    #[br(count = n, map = |x: [u8; 2]| x.to_vec())]
    #[bw(map = |v: &Vec<u8>| [v[0], v[1]])]
    items: Vec<u8>,
}

// A `restore_position` field is a peek and is never written: the `write_with` would be
// dropped.
/// Checks incompatible read-position and custom-write directives.
#[bin]
struct PeekWrite {
    /// Peeked integer also given an explicit writer.
    #[br(restore_position)]
    #[bw(write_with = bnb::codecs::leb128::write)]
    peeked: u64,

    /// Stored byte following the peek.
    body: u8,
}

// A stored field would get two canonical values: the reserved one in
// `to_canonical_bytes()`, the `calc` in `to_canonical()`.
/// Specifies a calculated value for an already reserved field.
#[bin]
struct ReservedCalc {
    /// Reserved byte assigned a separate calculation.
    #[reserved]
    #[bw(calc = 7)]
    pad: u8,
}

// `br(calc)` reads nothing, so there is nothing to map (the pre-existing rule, now spanned
// at the directive).
/// Assigns competing read-side calculation and conversion.
#[bin]
struct CalcRead {
    /// Input byte used by the calculation.
    raw: u8,

    /// Derived byte also marked for conversion.
    #[br(calc = raw, map = |x: u8| x)]
    derived: u8,
}

// An ignored field is defaulted on decode: the `calc` would never run (the other
// pre-existing `br(calc)` rule).
/// Declares a calculated read value on an ignored field.
#[bin]
struct CalcIgnore {
    /// Source byte for the calculation.
    raw: u8,

    /// Ignored byte whose read calculation would be lost.
    #[br(calc = raw & 1)]
    #[brw(ignore)]
    derived: u8,
}

// A `temp` peek is neither stored nor written: its `calc` would never run. (A stored peek
// may carry one; the canonical helpers recompute it.)
/// Combines a temporary, restored-position read with calculated output.
#[bin]
struct TempPeekCalc {
    /// Temporary peeked tag also given a write calculation.
    #[br(temp, restore_position)]
    #[bw(calc = self.body)]
    tag: u8,

    /// Stored source for the calculated tag.
    body: u8,
}

// The canonical encoder would write the reserved value as a plain `u16`, bypassing the
// `bw(map)` that makes the field one byte on the wire.
/// Applies custom wire mappings to a reserved field.
#[bin]
struct ReservedMap {
    /// Stored reserved value mapped to a different wire width.
    #[reserved]
    #[br(map = |x: u8| u16::from(x))]
    #[bw(map = |v: &u16| *v as u8)]
    pad: u16,
}

/// Nested collection whose length comes from external context.
#[bin(ctx(wide: u8))]
struct Child {
    /// Bytes sized by the caller-supplied width.
    #[br(count = wide)]
    data: Vec<u8>,
}

// `if` reads the inner type with its own codec: the context would never be passed.
/// Combines conditional presence and external context on a nested field.
#[bin]
struct IfCtx {
    /// Controls whether the nested value is present.
    flag: u8,

    /// Width passed as context to the nested decoder.
    wide: u8,

    /// Conditional child with a competing context directive.
    #[br(if(flag != 0), ctx { wide })]
    child: Option<Child>,
}

fn main() {}
