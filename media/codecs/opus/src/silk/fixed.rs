//! Arithmetic with fractions that are stored as whole numbers.
//!
//! `Q14` is how the comments here say that a number counts steps of 1 to 2 to the power of 14. What does not fit wraps
//! around, unless it says otherwise. Rounding is a part of the format: an encoder does the same, and compares.

use core::ops::{BitAnd, Shl, Shr};

/// The low half of a number.
#[expect(
    clippy::cast_possible_truncation,
    reason = "this is the one place that drops the upper bits"
)]
pub(super) const fn low(number: i64) -> i32 {
    number as i32
}

/// The same for a number that is half as wide.
#[expect(
    clippy::cast_possible_truncation,
    reason = "this is the one place that drops the upper bits"
)]
pub(super) const fn low_half(number: i32) -> i16 {
    number as i16
}

/// The nearest number that fits.
pub(super) fn limit(number: i32) -> i16 {
    low_half(number.clamp(i16::MIN.into(), i16::MAX.into()))
}

/// The product with a Q16 number, rounded down.
pub(super) fn scale(number: i32, factor: i32) -> i32 {
    low((i64::from(number) * i64::from(factor)).shr(16_u32))
}

/// The upper half of a product.
pub(super) fn high(one: i32, other: i32) -> i32 {
    low((i64::from(one) * i64::from(other)).shr(32_u32))
}

/// Drops this many bits, which has to be at least 1, and rounds to the nearest.
pub(super) fn round(number: i32, bits: u32) -> i32 {
    (number.shr(bits - 1) + 1).shr(1_u32)
}

/// The same for a product.
pub(super) fn round_product(one: i32, other: i32, bits: u32) -> i64 {
    ((i64::from(one) * i64::from(other)).shr(bits - 1) + 1).shr(1_u32)
}

/// About the square root. It is 0 for anything below 1.
pub(super) fn root(number: i32) -> i32 {
    if number <= 0 {
        return 0;
    }
    let zeros = number.leading_zeros();
    let after = number.shl(zeros).shr(24_u32).bitand(0x7F);
    let start = if zeros % 2 == 1 { 32768_i32 } else { 46214 };
    let start = start.shr(zeros / 2);
    start + scale(start, 213 * after)
}

/// About 2 to the power of `bits`, divided by `number`. At most the largest number there is.
pub(super) fn inverse(number: i32, bits: i32) -> i32 {
    let (number, room, inverse) = parts(number);
    let error = (1_i32.shl(29_u32) - scale(number, inverse)).shl(3_u32);
    let result = inverse.shl(16_u32).wrapping_add(scale(error, inverse));
    shift(result, bits - 61 + room)
}

/// About `number` times 2 to the power of `bits`, divided by `other`. At most the largest number there is.
pub(super) fn quotient(number: i32, other: i32, bits: i32) -> i32 {
    let (other, other_room, inverse) = parts(other);
    let room = number.wrapping_abs().leading_zeros().cast_signed() - 1;
    let number = number.shl(room);
    let result = scale(number, inverse);
    let error = number.wrapping_sub(high(other, result).shl(3_u32));
    shift(
        result.wrapping_add(scale(error, inverse)),
        bits - 29 - room + other_room,
    )
}

/// The next of a row of numbers that look random. The upper bits are the better ones.
pub(super) fn random(last: i32) -> i32 {
    last.wrapping_mul(196_314_165).wrapping_add(907_633_515)
}

/// The number moved up as far as it goes, by how many bits that is, and about its inverse.
fn parts(number: i32) -> (i32, i32, i32) {
    let room = number.wrapping_abs().leading_zeros().cast_signed() - 1;
    let number = number.shl(room);
    (number, room, i32::MAX.shr(2_u32) / number.shr(16_u32))
}

/// Moves the bits up, or down if `bits` is negative.
fn shift(number: i32, bits: i32) -> i32 {
    if bits < 0 {
        number.shr((-bits).min(31))
    } else {
        let moved = i64::from(number).shl(bits.min(31));
        low(moved.clamp(i32::MIN.into(), i32::MAX.into()))
    }
}
