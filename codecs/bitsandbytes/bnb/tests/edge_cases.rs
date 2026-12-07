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

    #[bin(big, read_only)]
    #[derive(Debug, PartialEq)]
    struct Small {
        #[br(parse_with = read_nibble)]
        v: u4,
    }

    #[test]
    fn parse_with_propagates_construction_error() {
        assert_eq!(Small::decode_exact(&[0x05]).unwrap().v, u4::new(5)); // in range
        let err = Small::decode_exact(&[0xFF]).unwrap_err(); // 0xFF doesn't fit in 4 bits
        assert_eq!(err.kind, ErrorKind::ValueOutOfRange { bits: 4 });
    }

    // --- restore_position over a non-slice seekable source ------------------------

    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Peeked {
        #[br(restore_position)]
        tag: u8,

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

    // --- full-width fields through the codec --------------------------------------

    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Wide128 {
        a: u128,
    }

    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Wide127 {
        a: u127,
        tail: bool, // 127 + 1 = 128 bits = 16 bytes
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

    // --- deep nesting -------------------------------------------------------------

    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Inner {
        a: u4,
        b: u4,
    }

    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Middle {
        #[nested]
        inner: Inner,

        c: u8,
    }

    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Outer {
        #[nested]
        middle: Middle,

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

    // --- a discriminant in each 32-bit limb of the 128-bit carrier -----------------

    /// The derive matches a discriminant limb by limb, so each limb carries one variant.
    #[derive(BitEnum, Clone, Copy, Debug, Eq, PartialEq)]
    #[bit_enum(u128)]
    #[repr(u128)]
    enum Limbs {
        First = 0x1,

        Second = 0x1_0000_0000,

        Third = 0x1_0000_0000_0000_0000,

        Fourth = 0x1_0000_0000_0000_0000_0000_0000,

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
