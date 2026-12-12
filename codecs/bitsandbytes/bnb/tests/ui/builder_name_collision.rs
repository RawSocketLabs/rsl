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

/// Raw names still occupy the same namespace.
#[derive(bnb::Builder)]
struct Duplicate {
    /// First claim on the method name.
    first: u8,

    /// Field that collides with a generated name.
    #[builder(setter = "r#first")]
    second: u8,
}

/// A setter cannot replace a state transition.
#[derive(bnb::Builder)]
#[builder(state = ())]
struct Transition {
    /// Field that collides with a generated name.
    #[builder(setter = "map_state")]
    tag: u8,
}

/// A skipped setter still needs storage.
#[derive(bnb::Builder)]
#[builder(state = ())]
struct Storage {
    /// Field that collides with a generated name.
    #[builder(skip_setter)]
    builder_state: u8,
}

/// A typed finish still reserves build.
#[derive(bnb::Builder)]
#[builder(error = bnb::BuilderError)]
struct Validated {
    /// Field that collides with a generated name.
    #[builder(setter = "build")]
    tag: u8,
}
