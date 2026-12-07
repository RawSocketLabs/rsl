#![allow(non_camel_case_types)]
use bnb::BitEnum;
type u2 = bnb::u3;

/// Covers four values under an alias whose actual storage has eight possible values.
#[derive(BitEnum, Clone, Copy)]
#[bit_enum(u2)]
enum WrongWidthName {
    /// First named value, encoded as zero.
    A,

    /// Second named value, encoded as one.
    B,

    /// Third named value, encoded as two.
    C,

    /// Last named value, leaving the upper half of the actual range uncovered.
    D,
}

fn main() {}
