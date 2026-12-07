//! `validate` runs in `build()`, so it needs the builder — it is incompatible with
//! `read_only` (and `no_builder`).
use bnb::bin;

/// Attaches builder validation to a read-only message that has no builder.
#[bin(read_only, validate = check)]
struct Frame {
    /// First decoded nibble.
    a: bnb::u4,

    /// Second decoded nibble.
    b: bnb::u4,
}

fn check(_: &Frame) -> Result<(), &'static str> {
    Ok(())
}

fn main() {}
