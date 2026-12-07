//! A `#[bitflags]` flag whose generated items would reuse a name the macro already
//! generates is an error at the field.
use bnb::bitflags;

// `all()` is the generated union of every flag.
/// Checks a flag accessor colliding with the aggregate flag operation.
#[bitflags(u8)]
#[derive(Clone, Copy)]
struct Fixed {
    /// Field named for the generated all-flags method.
    all: bool,

    /// Second independent bit.
    other: bool,
}

// Both flags want the constant `FIN`.
/// Declares two flags whose generated constant names coincide.
#[bitflags(u8)]
#[derive(Clone, Copy)]
struct SameConst {
    /// Lowercase source name normalized to an uppercase constant.
    fin: bool,

    /// Raw identifier producing the same constant.
    r#FIN: bool,
}

// The getter of `set_ack` is the `set_` mutator of `ack`.
/// Checks a field accessor colliding with another flag’s setter.
#[bitflags(u8)]
#[derive(Clone, Copy)]
struct Sibling {
    /// Field whose getter uses the generated setter name.
    set_ack: bool,

    /// Flag whose setter collides with its sibling.
    ack: bool,
}

fn main() {}
