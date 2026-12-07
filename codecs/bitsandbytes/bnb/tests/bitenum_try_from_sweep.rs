//! `TryFrom<uN>` of a closed `#[derive(BitEnum)]`, swept over caller-narrowed values.
//!
//! The optimizer-only wrong result `bitenum_sweep.rs` describes also reached the checked
//! conversion: `Small8::try_from(byte & 0b111)` accepted 7 as discriminant 0 under the
//! release profile at opt-levels 1 and `s` (`DESIGN.md` §8). The same tests placed in
//! `bitenum_sweep.rs` did not reproduce it, so they stay in a file of their own, with
//! the conversion in an out-of-line function. CI runs this file optimized
//! (`scripts/ci/run.py`, `BNB_OPTIMIZED_SWEEPS`).

mod macro_ {
    use std::hint::black_box;

    use bnb::BitEnum;

    /// Sparse closed enum for checking fallible conversion from an 8-bit raw value.
    #[derive(BitEnum, Clone, Copy, Debug, Eq, PartialEq)]
    #[bit_enum(u8, closed)]
    #[repr(u8)]
    enum Small8 {
        /// Zero input, which must remain distinct from a rejected high code.
        Zero = 0,

        /// First accepted value after the hole at one.
        Two = 2,

        /// Largest accepted value in the masked input range.
        Three = 3,
    }

    /// Sparse closed enum for checking fallible conversion from a 128-bit raw value.
    #[derive(BitEnum, Clone, Copy, Debug, Eq, PartialEq)]
    #[bit_enum(u128, closed)]
    enum Small128 {
        /// Zero input, which must remain distinct from a rejected high code.
        Zero = 0,

        /// First accepted value after the hole at one.
        Two = 2,

        /// Largest accepted value in the masked input range.
        Three = 3,
    }

    /// Out of line, as a consumer's parse function is.
    #[inline(never)]
    fn parse_small8(byte: u8) -> Option<Small8> {
        Small8::try_from(byte & 0b111).ok()
    }

    #[inline(never)]
    fn classify_small128(byte: u8) -> u8 {
        match Small128::try_from(u128::from((byte >> 4) & 0b111)) {
            Ok(Small128::Zero) => 0,
            Ok(Small128::Two) => 1,
            Ok(Small128::Three) => 2,
            Err(_) => 3,
        }
    }

    #[test]
    fn closed_enum_try_from_rejects_every_caller_masked_unknown() {
        for bits in 0..=u8::MAX {
            let expected = match bits & 0b111 {
                0 => Some(Small8::Zero),
                2 => Some(Small8::Two),
                3 => Some(Small8::Three),
                _ => None,
            };
            assert_eq!(parse_small8(black_box(bits)), expected, "{bits:#010b}");
        }
    }

    #[test]
    fn closed_u128_enum_try_from_classifies_every_caller_narrowed_value() {
        for bits in 0..=u8::MAX {
            let expected = match (bits >> 4) & 0b111 {
                0 => 0,
                2 => 1,
                3 => 2,
                _ => 3,
            };
            assert_eq!(classify_small128(black_box(bits)), expected, "{bits:#010b}");
        }
    }
}
