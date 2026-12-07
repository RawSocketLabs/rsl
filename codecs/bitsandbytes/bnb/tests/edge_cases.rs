//! Edge cases and gaps not covered elsewhere: the `WidthError` → `BitError` bridge,
//! `restore_position` over a non-slice seekable source, full-width (128-bit) fields
//! through the codec, deep nesting, and enum discriminants in every 32-bit limb.

mod macro_ {

    use bnb::{
        BitEnum, BitError, Bits, BufSource, ErrorKind, Source, UnknownDiscriminant, WidthError,
        bin, u4, u127,
    };

    // --- the `From<WidthError> for BitError` bridge -------------------------------

    #[test]
    fn construction_error_bridges_into_bit_error() {
        let e = WidthError::ValueTooLarge { value: 20, bits: 4 };
        let be: BitError = e.into();
        assert_eq!(be.kind, ErrorKind::ValueOutOfRange { bits: 4 });
        assert_eq!(be.at, 0); // no cursor context for a borrowed construction failure
    }

    /// A custom `parse_with` that builds a `u4` with `try_new` and lets the construction
    /// error `?`-propagate as a `BitError` (the bridge in action).
    fn read_nibble<S: Source>(r: &mut S) -> Result<u4, BitError> {
        let raw: u8 = r.read()?;
        Ok(u4::try_new(raw)?) // bnb::WidthError -> BitError via `?`
    }

    /// A four-bit field decoded by the custom parser.
    #[bin(big, read_only)]
    #[derive(Debug, PartialEq)]
    struct Small {
        /// Value produced by the custom parser.
        #[br(parse_with = read_nibble)]
        v: u4,
    }

    #[test]
    fn parse_with_propagates_construction_error() {
        assert_eq!(Small::decode_exact(&[0x05]).unwrap().v, u4::new(5)); // in range
        let err = Small::decode_exact(&[0xFF]).unwrap_err(); // 0xFF doesn't fit in 4 bits
        assert_eq!(err.kind, ErrorKind::ValueOutOfRange { bits: 4 });
    }

    /// Prefix peek on a seekable non-slice source, followed by a full word read at the restored
    /// position.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Peeked {
        /// Prefix read with cursor restoration.
        #[br(restore_position)]
        tag: u8,

        /// Word read from the same starting position.
        full: u16,
    }

    #[test]
    fn restore_position_works_over_buf_source() {
        // `BufSource` is a `SeekSource`; the rewind must work at runtime (not just over a
        // slice `BitReader`), seeking back within the retained buffer.
        let mut src = BufSource::new(&[0xAB, 0xCD][..]);
        let p = Peeked::decode(&mut src).unwrap();
        assert_eq!(p.tag, 0xAB); // peeked
        assert_eq!(p.full, 0xABCD); // then re-read as the high byte of the u16
    }

    /// Single field occupying the entire 128-bit read window.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Wide128 {
        /// All 128 wire bits.
        a: u128,
    }

    /// A maximum-width stream split one bit before the end.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Wide127 {
        /// Leading 127 wire bits.
        a: u127,

        /// Final bit adjacent to the wide field.
        tail: bool,
    }

    #[test]
    fn full_width_fields_round_trip() {
        let w = Wide128 {
            a: 0x0123_4567_89AB_CDEF_FEDC_BA98_7654_3210,
        };
        let bytes = w.to_bytes().unwrap();
        assert_eq!(bytes.len(), 16);
        assert_eq!(Wide128::decode_exact(&bytes).unwrap(), w);

        let w = Wide127 {
            a: u127::from_raw(u128::MAX),
            tail: true,
        };
        let bytes = w.to_bytes().unwrap();
        assert_eq!(bytes.len(), 16);
        let back = Wide127::decode_exact(&bytes).unwrap();
        assert_eq!(back.a, u127::from_raw(u128::MAX));
        assert!(back.tail);
    }

    /// Two nibbles forming the innermost byte of a three-level nested message.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Inner {
        /// First nibble in the innermost byte.
        a: u4,

        /// Second nibble in the innermost byte.
        b: u4,
    }

    /// Nest the nibble pair before a full byte.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Middle {
        /// Nested pair of nibbles.
        #[nested]
        inner: Inner,

        /// Byte following the inner pair.
        c: u8,
    }

    /// Three-level stream nesting ending in an independent byte.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Outer {
        /// Middle record encoded recursively.
        #[nested]
        middle: Middle,

        /// Byte following the complete middle record.
        d: u8,
    }

    #[test]
    fn three_levels_of_nesting_round_trip() {
        let o = Outer {
            middle: Middle {
                inner: Inner {
                    a: u4::new(1),
                    b: u4::new(2),
                },
                c: 3,
            },
            d: 4,
        };
        let bytes = o.to_bytes().unwrap();
        assert_eq!(bytes, [0x12, 0x03, 0x04]); // (1<<4 | 2), c, d
        assert_eq!(Outer::decode_exact(&bytes).unwrap(), o);
    }

    /// The 128-bit discriminant matcher must examine all four 32-bit limbs. Each named variant
    /// sets a bit in a different limb.
    #[derive(BitEnum, Clone, Copy, Debug, Eq, PartialEq)]
    #[bit_enum(u128)]
    #[repr(u128)]
    enum Limbs {
        /// Named value with its set bit in the low 32-bit limb.
        First = 0x1,

        /// Named value with its set bit in the second 32-bit limb.
        Second = 0x1_0000_0000,

        /// Named value with its set bit in the third 32-bit limb.
        Third = 0x1_0000_0000_0000_0000,

        /// Named value with its set bit in the highest 32-bit limb.
        Fourth = 0x1_0000_0000_0000_0000_0000_0000,

        /// Unrecognized value retaining the full discriminant.
        #[catch_all]
        Other(u128),
    }

    #[test]
    fn enum_discriminant_in_each_limb_decodes_to_its_own_variant() {
        assert_eq!(Limbs::from_bits(1), Limbs::First);
        assert_eq!(Limbs::from_bits(1 << 32), Limbs::Second);
        assert_eq!(Limbs::from_bits(1 << 64), Limbs::Third);
        assert_eq!(Limbs::from_bits(1 << 96), Limbs::Fourth);
        let mixed = (1 << 96) | 1;
        assert_eq!(Limbs::from_bits(mixed), Limbs::Other(mixed));
        assert_eq!(Limbs::from(1u128 << 64), Limbs::Third);
    }

    /// A closed enum with no variants: its `TryFrom` has only the rejecting arm, which
    /// must not surface as dead code in the consumer's crate.
    #[deny(unreachable_code)]
    mod no_variants {
        use bnb::BitEnum;

        /// Closed enum with no variants, so every discriminant is rejected.
        #[derive(BitEnum, Clone, Copy, Debug, Eq, PartialEq)]
        #[bit_enum(u8, closed)]
        pub enum Empty {}
    }

    #[test]
    fn closed_enum_without_variants_rejects_every_value() {
        let unknown = UnknownDiscriminant::new(7, "Empty");
        assert_eq!(no_variants::Empty::try_from(7u8), Err(unknown));
    }
}
