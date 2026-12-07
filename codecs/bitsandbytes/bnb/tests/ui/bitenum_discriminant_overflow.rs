use bnb::BitEnum;

/// Checks a successor discriminant at the end of the unsigned 128-bit range.
#[derive(BitEnum, Clone, Copy)]
#[bit_enum(u128, closed)]
enum Overflow {
    /// Largest representable discriminant.
    Last = 340282366920938463463374607431768211455,

    /// Implicit successor that cannot fit in 128 bits.
    TooFar,
}

fn main() {}
