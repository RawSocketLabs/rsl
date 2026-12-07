//! `#[derive(BitEnum)]` decoding, swept over every value of each enum.
//!
//! These guard a wrong result that only an optimized build produced: LLVM compiled the
//! generated `u128` discriminant match into a lookup table one entry short for some values
//! known to fit a few bits, so the all-ones value decoded as discriminant 0 (`DESIGN.md`
//! §8). Which shapes failed depended on the compiler and opt-level, and at
//! `opt-level = 0` every test here passes with or without the fix, so CI also runs this
//! file optimized (`scripts/ci/run.py`, `BNB_OPTIMIZED_SWEEPS`), for example:
//!
//! ```sh
//! cargo test --release -p bitsandbytes --test bitenum_sweep --config profile.release.opt-level=1
//! ```
//!
//! The `TryFrom` test here pins the error value for whole bytes and cannot see the wrong
//! result. The tests that can are in `bitenum_try_from_sweep.rs`: placed in this file,
//! they did not reproduce it.
//!
//! Each expected value comes from a hand-written match on a native integer, and each
//! input passes through `black_box` so the decode is not folded at compile time.

mod macro_ {
    use std::hint::black_box;

    use bnb::{BitEnum, Bits, UnknownDiscriminant, bitfield, u1, u2, u3, u4, u6, u9, u12};

    /// Sparse three-bit enum with a catch-all: the shape that decoded `0b111` as `Zero`.
    #[derive(BitEnum, Clone, Copy, Debug, Eq, PartialEq)]
    #[bit_enum(u3)]
    #[repr(u8)]
    enum Mode {
        Zero = 0b000,

        Two = 0b010,

        Three = 0b011,

        #[catch_all]
        Reserved(u3),
    }

    #[bitfield(u8, bits = msb)]
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    struct Inner {
        flag: bool,
        spare: u1,
        mode: Mode,
    }

    #[bitfield(u16, bits = msb)]
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    struct Outer {
        head: u8,
        inner: Inner,
        tail: u3,
    }

    fn expected_mode(bits: u8) -> Mode {
        match bits {
            0b000 => Mode::Zero,
            0b010 => Mode::Two,
            0b011 => Mode::Three,
            other => Mode::Reserved(u3::new(other)),
        }
    }

    /// The width is an alias, which the macro cannot read by name.
    type Three = u3;

    #[derive(BitEnum, Clone, Copy, Debug, Eq, PartialEq)]
    #[bit_enum(Three)]
    #[repr(u8)]
    enum Aliased {
        Zero = 0,

        Two = 2,

        Three = 3,

        #[catch_all]
        Other(Three),
    }

    #[bitfield(u8, bits = lsb)]
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    struct AliasedField {
        kind: Aliased,
        rest: u2,
    }

    /// Every value has a variant, so there is no catch-all.
    #[derive(BitEnum, Clone, Copy, Debug, Eq, PartialEq)]
    #[bit_enum(u2)]
    enum Quad {
        A,
        B,
        C,
        D,
    }

    #[bitfield(u8, bits = msb)]
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    struct QuadField {
        pad: u2,
        quad: Quad,
    }

    #[derive(BitEnum, Clone, Copy, Debug, Eq, PartialEq)]
    #[bit_enum(u6)]
    #[repr(u8)]
    enum Six {
        Idle = 0,

        Data = 1,

        Last = 0x3E,

        #[catch_all]
        Other(u6),
    }

    #[bitfield(u8, bits = msb)]
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    struct SixField {
        pad: u2,
        six: Six,
    }

    fn expected_six(bits: u8) -> Six {
        match bits {
            0 => Six::Idle,
            1 => Six::Data,
            0x3E => Six::Last,
            other => Six::Other(u6::new(other)),
        }
    }

    /// Wider than a byte, in a slot of its own width.
    #[derive(BitEnum, Clone, Copy, Debug, Eq, PartialEq)]
    #[bit_enum(u12)]
    #[repr(u16)]
    enum Twelve {
        Low = 0,

        Mid = 0x100,

        High = 0xFFE,

        #[catch_all]
        Other(u12),
    }

    #[bitfield(u16, bits = msb)]
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    struct TwelveField {
        pad: u4,
        twelve: Twelve,
    }

    /// Wider than a byte, but every discriminant fits three bits.
    #[derive(BitEnum, Clone, Copy, Debug, Eq, PartialEq)]
    #[bit_enum(u12)]
    #[repr(u16)]
    enum Small12 {
        Zero = 0,

        Two = 2,

        Three = 3,

        #[catch_all]
        Other(u12),
    }

    /// The 12-bit enum read from a three-bit slot, so its match sees a three-bit value.
    #[bitfield(u16, bits = msb)]
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    struct NarrowSlot {
        pad: u4,

        #[bits(3)]
        kind: Small12,

        rest: u9,
    }

    /// One constant per variant: the result shape the optimizer turns into a table.
    fn small12_index(kind: Small12) -> u8 {
        match kind {
            Small12::Zero => 0,
            Small12::Two => 1,
            Small12::Three => 2,
            Small12::Other(_) => 3,
        }
    }

    fn expected_small12_index(bits: u16) -> u8 {
        match bits {
            0 => 0,
            2 => 1,
            3 => 2,
            _ => 3,
        }
    }

    /// A closed set on a primitive width: gets the checked `TryFrom<u8>`.
    #[derive(BitEnum, Clone, Copy, Debug, Eq, PartialEq)]
    #[bit_enum(u8, closed)]
    #[repr(u8)]
    enum Op {
        Ping = 1,
        Pong = 2,
        Close = 0xFF,
    }

    #[test]
    fn catch_all_enum_decodes_every_value_directly() {
        for bits in 0..8u8 {
            let got = Mode::from_bits(black_box(u128::from(bits)));
            assert_eq!(got, expected_mode(bits), "{bits:#05b}");
        }
    }

    #[test]
    fn catch_all_enum_decodes_every_value_through_a_bitfield_getter() {
        for bits in 0..32u8 {
            let inner = Inner::from_bits(black_box(u128::from(bits)));
            assert_eq!(inner.mode(), expected_mode(bits & 0b111), "{bits:#07b}");
        }
    }

    #[test]
    fn catch_all_enum_decodes_every_value_through_a_nested_bitfield() {
        for bits in 0..=u16::MAX {
            let outer = Outer::from_bits(black_box(u128::from(bits)));
            let mode = u8::try_from((bits >> 3) & 0b111).expect("three bits");
            assert_eq!(outer.inner().mode(), expected_mode(mode), "{bits:#018b}");
        }
    }

    #[test]
    fn alias_width_enum_decodes_every_value_through_a_bitfield_getter() {
        for bits in 0..32u8 {
            let field = AliasedField::from_bits(black_box(u128::from(bits)));
            let expected = match bits & 0b111 {
                0 => Aliased::Zero,
                2 => Aliased::Two,
                3 => Aliased::Three,
                other => Aliased::Other(u3::new(other)),
            };
            assert_eq!(field.kind(), expected, "{bits:#07b}");
        }
    }

    #[test]
    fn exhaustive_enum_decodes_every_value_through_a_bitfield_getter() {
        for bits in 0..16u8 {
            let field = QuadField::from_bits(black_box(u128::from(bits)));
            let expected = match bits & 0b11 {
                0 => Quad::A,
                1 => Quad::B,
                2 => Quad::C,
                _ => Quad::D,
            };
            assert_eq!(field.quad(), expected, "{bits:#06b}");
            assert_eq!(
                Quad::from_bits(black_box(u128::from(bits))),
                expected,
                "{bits:#06b}"
            );
        }
    }

    #[test]
    fn six_bit_enum_decodes_every_value_through_a_bitfield_getter() {
        for bits in 0..=u8::MAX {
            let field = SixField::from_bits(black_box(u128::from(bits)));
            assert_eq!(field.six(), expected_six(bits & 0x3F), "{bits:#010b}");
        }
    }

    /// A caller that only asks "is it the catch-all" gives the optimizer one-bit results.
    #[test]
    fn six_bit_enum_classifies_every_value_as_known_or_catch_all() {
        for bits in 0..=u8::MAX {
            let field = SixField::from_bits(black_box(u128::from(bits)));
            let known = matches!(bits & 0x3F, 0 | 1 | 0x3E);
            assert_eq!(!matches!(field.six(), Six::Other(_)), known, "{bits:#010b}");
        }
    }

    #[test]
    fn twelve_bit_enum_decodes_every_value_through_a_bitfield_getter() {
        for bits in 0..=u16::MAX {
            let field = TwelveField::from_bits(black_box(u128::from(bits)));
            let expected = match bits & 0xFFF {
                0 => Twelve::Low,
                0x100 => Twelve::Mid,
                0xFFE => Twelve::High,
                other => Twelve::Other(u12::new(other)),
            };
            assert_eq!(field.twelve(), expected, "{bits:#018b}");
        }
    }

    #[test]
    fn wide_enum_in_a_narrow_slot_decodes_every_value() {
        for bits in 0..=u16::MAX {
            let field = NarrowSlot::from_bits(black_box(u128::from(bits)));
            let expected = match (bits >> 9) & 0b111 {
                0 => Small12::Zero,
                2 => Small12::Two,
                3 => Small12::Three,
                other => Small12::Other(u12::new(other)),
            };
            assert_eq!(field.kind(), expected, "{bits:#018b}");
        }
    }

    #[test]
    fn wide_enum_in_a_narrow_slot_classifies_every_value() {
        for bits in 0..=u16::MAX {
            let field = NarrowSlot::from_bits(black_box(u128::from(bits)));
            let expected = expected_small12_index((bits >> 9) & 0b111);
            assert_eq!(small12_index(field.kind()), expected, "{bits:#018b}");
        }
    }

    #[test]
    fn wide_enum_classifies_every_caller_masked_value() {
        for bits in 0..=u8::MAX {
            let got = Small12::from_bits(u128::from(black_box(bits) & 0b111));
            let expected = expected_small12_index(u16::from(bits & 0b111));
            assert_eq!(small12_index(got), expected, "{bits:#010b}");
        }
    }

    #[test]
    fn closed_enum_try_from_accepts_only_its_discriminants() {
        for bits in 0..=u8::MAX {
            let expected = match bits {
                1 => Ok(Op::Ping),
                2 => Ok(Op::Pong),
                0xFF => Ok(Op::Close),
                other => Err(UnknownDiscriminant::new(u128::from(other), "Op")),
            };
            assert_eq!(Op::try_from(black_box(bits)), expected, "{bits:#010b}");
        }
    }

    #[test]
    fn closed_enum_decodes_each_discriminant() {
        for (bits, expected) in [(1u8, Op::Ping), (2, Op::Pong), (0xFF, Op::Close)] {
            let got = Op::from_bits(black_box(u128::from(bits)));
            assert_eq!(got, expected, "{bits:#010b}");
        }
    }
}
