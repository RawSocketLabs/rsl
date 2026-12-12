//! A builder field's setter is named after the field, so a field named `build` would
//! collide with the builder's own `build()`.
use bnb::bin;

/// Standalone builder derive with a setter that would shadow finalization.
#[derive(bnb::Builder)]
struct Plain {
    /// Field whose setter conflicts with the final build method.
    build: u8,
}

/// Checks the same setter collision through the message attribute macro.
#[bin(big)]
struct Message {
    /// Ordinary encoded tag.
    tag: u8,

    /// Field whose generated setter would collide with build.
    build: u8,
}

fn main() {}

#[derive(bnb::Builder)]
struct Duplicate {
    first: u8,
    #[builder(setter = "r#first")]
    second: u8,
}

#[derive(bnb::Builder)]
#[builder(state = ())]
struct Transition {
    #[builder(setter = "map_state")]
    tag: u8,
}

#[derive(bnb::Builder)]
#[builder(state = ())]
struct Storage {
    #[builder(skip_setter)]
    builder_state: u8,
}

#[derive(bnb::Builder)]
#[builder(error = bnb::BuilderError)]
struct Validated {
    #[builder(setter = "build")]
    tag: u8,
}
