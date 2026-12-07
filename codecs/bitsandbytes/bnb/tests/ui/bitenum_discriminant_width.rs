use bnb::BitEnum;

/// Checks an explicit discriminant against a two-bit width.
#[derive(BitEnum, Clone, Copy)]
#[bit_enum(bnb::u2)]
enum OutOfWidth {
    /// Representable discriminant zero.
    A = 0,

    /// Representable discriminant one.
    B = 1,

    /// Representable discriminant two.
    C = 2,

    /// Discriminant nine, outside the two-bit range.
    D = 9,
}

fn main() {}
