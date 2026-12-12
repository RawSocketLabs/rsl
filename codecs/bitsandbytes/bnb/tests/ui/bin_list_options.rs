//! Unsupported combinations must be rejected at declaration time.

/// The builder has no count to validate.
#[bnb::bin(validate_counts)]
struct NoCounts {
    /// An ordinary scalar.
    value: u8,
}

/// The length cannot count both elements and bytes.
#[bnb::bin]
struct Both {
    /// Two prefix directives on a single field.
    #[brw(size_prefix = u8, count_prefix = u16)]
    values: Vec<u16>,
}

/// An external count conflicts with the region boundary.
#[bnb::bin]
struct Count {
    /// A separately counted vector.
    #[br(count = 2)]
    #[brw(size_prefix = u8)]
    values: Vec<u16>,
}

/// A non-container cannot carry a list prefix.
#[bnb::bin]
struct Scalar {
    /// An invalid prefixed scalar.
    #[brw(size_prefix = u8)]
    value: u16,
}

/// Width validation applies to packed slots only.
#[derive(bnb::Builder)]
#[builder(validate_widths)]
struct Unpacked {
    /// Plain field without bit slots.
    value: u16,
}

/// Logical views have a custom conversion that owns its truncation policy.
#[bnb::bitfield(u8)]
#[builder(validate_widths)]
#[derive(Clone, Copy)]
struct Projected {
    /// A view is not a plain integer slot.
    #[view(bits = 3, dynamic, read = |raw: u8, _s: &Self| raw, write = |v: u8| v)]
    projected: u8,
}

fn main() {}
