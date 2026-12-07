//! A `#[bits(N)]` slot wider than its field type's `Bits::BITS` must be a compile error:
//! the getter would hand the type bits it cannot hold (a `BitEnum` then panics on an
//! unknown discriminant; a primitive silently truncates).

use bnb::{bitfield, u2, BitEnum};

/// Two-bit enum used to check the maximum width of its bitfield slot.
#[derive(BitEnum, Clone, Copy, Debug)]
#[bit_enum(u2)]
enum Mode {
    /// Mode code zero.
    A,

    /// Mode code one.
    B,

    /// Mode code two.
    C,

    /// Mode code three.
    D,
}

/// Assigns a two-bit enum to a three-bit slot.
#[bitfield(u8, bits = msb)]
#[derive(Clone, Copy)]
struct Header {
    /// Value that cannot occupy all declared slot bits.
    #[bits(3)]
    mode: Mode, // a 2-bit enum in a 3-bit slot

    /// Following two-bit field.
    rest: u2,
}

fn main() {}
