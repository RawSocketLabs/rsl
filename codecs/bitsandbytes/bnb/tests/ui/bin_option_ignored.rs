//! A container option that the item's kind cannot honour is an error at the option, naming
//! where it belongs, instead of being parsed and ignored. (`no_builder` on an item that has
//! no builder is true, so it is accepted: `tests/bin_macro.rs`.)
use bnb::bin;

/// Wire representation supplying its own big-endian layout.
#[bin(big)]
struct Wire {
    /// Word converted into the logical form.
    a: u16,
}

/// Logical newtype used by the conversion implementations.
struct Logical(u16);
impl From<Wire> for Logical {
    fn from(w: Wire) -> Self {
        Logical(w.a)
    }
}
impl From<&Logical> for Wire {
    fn from(l: &Logical) -> Self {
        Wire { a: l.0 }
    }
}

// The wire type's own order applies: `little` here would silently do nothing.
/// Mapped wrapper that attempts to override its wire type’s byte order.
#[bin(little, wire = Wire)]
struct MappedOrder(u16);

// The seek check `forward_only` asks for is the wire type's to make.
/// Mapped wrapper that attempts to set cursor behavior owned by its wire type.
#[bin(forward_only, try_wire = Wire)]
struct MappedForward(u16);

// A codec newtype has no fields for `auto_len` to target.
/// Codec newtype with a field-based length calculation it cannot apply.
#[bin(codec = bnb::codecs::leb128, auto_len(a.b = count(c)))]
struct CodecAutoLen(u64);

// Enum-level `auto_len` was parsed and dropped: the lengths stayed `Auto`.
/// Enum given a nested count directive supported only for struct fields.
#[bin(big, auto_len(header.len = count(items)))]
enum EnumAutoLen {
    /// Tagged payload used to exercise the enum-level diagnostic.
    #[bin(magic = 1u8)]
    Data {
        /// Length byte in the payload.
        len: u8,

        /// Data byte named by the length expression.
        items: u8,
    },
}

fn main() {}
