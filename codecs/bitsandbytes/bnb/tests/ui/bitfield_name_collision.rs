//! A `#[bitfield]` field whose generated accessors would reuse a name the macro already
//! generates is an error at the field, not a duplicate-definition error from inside the
//! generated impl.
use bnb::{BitsBuilder, bitfield};

// `new` is the generated all-zero constructor.
/// Tests a field getter colliding with the generated constructor.
#[bitfield(u8)]
#[derive(Clone, Copy)]
struct Fixed {
    /// Getter name already used by the constructor.
    new: bnb::u4,

    /// Remaining four bits of the word.
    rest: bnb::u4,
}

// The getter of `with_low` is the `with_` setter of `low`.
/// Tests a getter colliding with a sibling field’s generated setter.
#[bitfield(u8)]
#[derive(Clone, Copy)]
struct Sibling {
    /// Field that generates the conflicting setter name.
    low: bnb::u4,

    /// Field whose getter would have that same name.
    with_low: bnb::u4,
}

// With the builder, `builder()` is generated too.
/// Tests a getter colliding with the generated builder entry point.
#[bitfield(u8)]
#[derive(BitsBuilder, Clone, Copy)]
struct WithBuilder {
    /// Field named for the generated builder method.
    builder: bnb::u4,

    /// Remaining four bits of the word.
    rest: bnb::u4,
}

fn main() {}
