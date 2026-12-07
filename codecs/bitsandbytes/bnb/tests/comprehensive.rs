//! Exhaustive behavioral coverage of the codec: every backing width, both bit
//! orders, every field-width form, masking/overflow, deep nesting, byte-order,
//! enum exhaustiveness/catch-all, and error paths. Codec-only, so it runs with
//! and without the `binrw` feature.

mod macro_ {

    use bnb::{BitEnum, Bits, bitfield, u2, u3, u4, u5, u12, u24};

    // ---------------------------------------------------------------------------
    // Every backing width packs/unpacks correctly.
    // ---------------------------------------------------------------------------

    #[bitfield(u8, bits = msb)]
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    struct B8 {
        hi: u4,
        lo: u4,
    }

    #[bitfield(u32, bits = msb, bytes = big)]
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    struct B32 {
        a: u8,
        b: u12,
        c: u12,
    }

    #[bitfield(u64, bits = msb)]
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    struct B64 {
        tag: u4,
        payload: bnb::u60,
    }

    #[bitfield(u128, bits = msb)]
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    struct B128 {
        version: u4,
        rest: bnb::u124,
    }

    #[test]
    fn all_backings_round_trip() {
        let b8 = B8::new().with_hi(u4::new(0xA)).with_lo(u4::new(0x5));
        assert_eq!(b8.to_raw(), 0xA5);
        assert_eq!(b8.hi(), u4::new(0xA));

        let b32 = B32::new()
            .with_a(0xFF)
            .with_b(u12::new(0xABC))
            .with_c(u12::new(0xDEF));
        // a in bits 24..=31, b in 12..=23, c in 0..=11.
        assert_eq!(b32.to_raw(), 0xFF_ABC_DEF);
        assert_eq!(b32.to_be_bytes(), [0xFF, 0xAB, 0xCD, 0xEF]);

        let b64 = B64::new()
            .with_tag(u4::new(0x9))
            .with_payload(bnb::u60::new(0x123));
        assert_eq!(b64.tag(), u4::new(9));
        assert_eq!(b64.payload(), bnb::u60::new(0x123));

        let b128 = B128::new().with_version(u4::new(6));
        assert_eq!(b128.version(), u4::new(6));
        assert_eq!(b128.to_raw() >> 124, 6);
    }

    // ---------------------------------------------------------------------------
    // MSB vs LSB are mirror images of each other.
    // ---------------------------------------------------------------------------

    #[bitfield(u8, bits = msb)]
    #[derive(Clone, Copy)]
    struct Msb {
        first: u3,
        second: u5,
    }

    #[bitfield(u8, bits = lsb)]
    #[derive(Clone, Copy)]
    struct Lsb {
        first: u3,
        second: u5,
    }

    #[test]
    fn bit_order_is_mirrored() {
        // MSB: `first` (0b101) lands in the high 3 bits (offset 5) -> 0b1010_0000.
        let m = Msb::new().with_first(u3::new(0b101));
        assert_eq!(m.to_raw(), 0b1010_0000);

        // LSB: the same value lands in the low 3 bits -> 0b0000_0101.
        let l = Lsb::new().with_first(u3::new(0b101));
        assert_eq!(l.to_raw(), 0b0000_0101);
    }

    // ---------------------------------------------------------------------------
    // The three width forms agree on the same layout.
    // ---------------------------------------------------------------------------

    #[bitfield(u16, bits = msb)]
    #[derive(Clone, Copy)]
    struct Inferred {
        a: u5,
        b: bnb::u7,
        c: u4,
    }

    #[bitfield(u16, bits = msb)]
    #[derive(Clone, Copy)]
    struct Widths {
        #[bits(5)]
        a: u8,

        #[bits(7)]
        b: u8,

        #[bits(4)]
        c: u8,
    }

    #[bitfield(u16)]
    #[derive(Clone, Copy)]
    struct Ranges {
        #[bits(11..=15)]
        a: u8,

        #[bits(4..=10)]
        b: u8,

        #[bits(0..=3)]
        c: u8,
    }

    #[test]
    fn width_forms_produce_identical_layouts() {
        let i = Inferred::new().with_a(u5::new(2)).with_c(u4::new(3));
        let w = Widths::new().with_a(2).with_c(3);
        let r = Ranges::new().with_a(2).with_c(3);
        assert_eq!(i.to_raw(), 0x1003);
        assert_eq!(w.to_raw(), 0x1003);
        assert_eq!(r.to_raw(), 0x1003);
    }

    // ---------------------------------------------------------------------------
    // Masking: oversized values are masked to the field width, never bleed.
    // ---------------------------------------------------------------------------

    #[test]
    fn field_setters_mask_to_width() {
        // `with_` masks the incoming value, and never disturbs neighbours.
        let b = B8::new().with_hi(u4::new(0xF)).with_lo(u4::new(0xF));
        assert_eq!(b.to_raw(), 0xFF);
        // Setting hi again does not touch lo.
        let b = b.with_hi(u4::new(0x3));
        assert_eq!(b.to_raw(), 0x3F);

        // from_raw stores the whole backing; getters mask out their slice.
        let b = B8::from_raw(0xFF);
        assert_eq!(b.hi(), u4::new(0xF));
        assert_eq!(b.lo(), u4::new(0xF));
    }

    // An explicit `#[bits(N)]` / `#[bits(A..=B)]` slot may be narrower than its field type, so
    // a setter can be handed more bits than the slot holds. Those are masked to the slot: the
    // low bits are stored and nothing spills into the neighbouring fields. Every neighbour
    // starts at zero below, so a single spilled bit shows up in `to_raw` and in its getter.

    #[bitfield(u16, bits = lsb)]
    #[derive(Clone, Copy)]
    struct WidthsLsb {
        #[bits(5)]
        a: u8,

        #[bits(7)]
        b: u8,

        #[bits(4)]
        c: u8,
    }

    #[test]
    fn with_setter_masks_an_over_wide_value_to_its_slot() {
        // msb, `#[bits(7)]`: `b` is bits 4..=10, below `a` (11..=15).
        let w = Widths::new().with_b(0xFF);
        assert_eq!(w.to_raw(), 0b0000_0111_1111_0000);
        assert_eq!((w.a(), w.b(), w.c()), (0, 0x7F, 0));

        // lsb, `#[bits(5)]`: `a` is bits 0..=4, below `b` (5..=11).
        let l = WidthsLsb::new().with_a(0xFF);
        assert_eq!(l.to_raw(), 0b0000_0000_0001_1111);
        assert_eq!((l.a(), l.b(), l.c()), (0x1F, 0, 0));

        // manual range, `#[bits(0..=3)]`: `c` is below `b` (4..=10).
        let r = Ranges::new().with_c(0xFF);
        assert_eq!(r.to_raw(), 0b0000_0000_0000_1111);
        assert_eq!((r.a(), r.b(), r.c()), (0, 0, 0x0F));
    }

    #[test]
    fn set_setter_masks_an_over_wide_value_to_its_slot() {
        let mut w = Widths::new();
        w.set_b(0xFF);
        assert_eq!(w.to_raw(), 0b0000_0111_1111_0000);
        assert_eq!((w.a(), w.b(), w.c()), (0, 0x7F, 0));

        let mut l = WidthsLsb::new();
        l.set_a(0xFF);
        assert_eq!(l.to_raw(), 0b0000_0000_0001_1111);
        assert_eq!((l.a(), l.b(), l.c()), (0x1F, 0, 0));

        let mut r = Ranges::new();
        r.set_c(0xFF);
        assert_eq!(r.to_raw(), 0b0000_0000_0000_1111);
        assert_eq!((r.a(), r.b(), r.c()), (0, 0, 0x0F));
    }

    // The same holds for field types that go through the const `Bits` pair rather than a
    // primitive cast: a `UInt`, and a hand-written `impl_bits!` type.

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Octet(u8);

    bnb::impl_bits! {
        impl Bits for Octet {
            const BITS: u32 = 8;
            const fn into_bits(self) -> u128 {
                self.0 as u128
            }
            const fn from_bits(raw: u128) -> Self {
                Octet(raw.to_le_bytes()[0])
            }
        }
    }

    #[bitfield(u16, bits = msb)]
    #[derive(Clone, Copy)]
    struct NarrowSlots {
        head: u4,

        #[bits(3)]
        small: u5, // a 5-bit `UInt` in a 3-bit slot (bits 9..=11)

        #[bits(4)]
        octet: Octet, // an 8-bit custom type in a 4-bit slot (bits 5..=8)

        tail: u5,
    }

    #[test]
    fn uint_and_custom_fields_in_a_narrower_slot_are_masked_by_both_setters() {
        let n = NarrowSlots::new().with_small(u5::new(0b1_1111));
        assert_eq!(n.to_raw(), 0b0000_1110_0000_0000);
        assert_eq!(n.head(), u4::new(0));

        let n = NarrowSlots::new().with_octet(Octet(0xFF));
        assert_eq!(n.to_raw(), 0b0000_0001_1110_0000);
        assert_eq!((n.small(), n.octet()), (u5::new(0), Octet(0x0F)));

        let mut n = NarrowSlots::new();
        n.set_small(u5::new(0b1_1111));
        n.set_octet(Octet(0xFF));
        assert_eq!(n.to_raw(), 0b0000_1111_1110_0000);
        assert_eq!((n.head(), n.tail()), (u4::new(0), u5::new(0)));
    }

    // ---------------------------------------------------------------------------
    // Reserved / padding: declared width may be < backing width.
    // ---------------------------------------------------------------------------

    #[bitfield(u8, bits = msb)]
    #[derive(Clone, Copy)]
    struct Partial {
        flag: bool,
        value: u4,
    } // 5 of 8 bits used

    #[test]
    fn partial_width_leaves_high_bits_clear() {
        let p = Partial::new().with_flag(true).with_value(u4::new(0xF));
        // 5 bits: flag at offset 4, value at 0..=3.
        assert_eq!(p.to_raw(), 0b0001_1111);
        assert_eq!(<Partial as Bits>::BITS, 5);
    }

    // ---------------------------------------------------------------------------
    // Deep nesting: bitfield in bitfield in bitfield.
    // ---------------------------------------------------------------------------

    #[bitfield(u8, bits = msb)]
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    struct Inner {
        x: u2,
        y: u2,
    } // 4 bits

    #[bitfield(u8, bits = msb)]
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    struct Middle {
        inner: Inner,
        z: u4,
    } // 8 bits

    #[bitfield(u16, bits = msb)]
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    struct Outer {
        middle: Middle,
        w: u8,
    } // 16 bits

    #[test]
    fn three_levels_of_nesting_compose() {
        let v = Outer::new()
            .with_middle(
                Middle::new()
                    .with_inner(Inner::new().with_x(u2::new(0b11)).with_y(u2::new(0b01)))
                    .with_z(u4::new(0xA)),
            )
            .with_w(0x42);
        // middle occupies the high byte: inner(4) | z(4) = 1101_1010 = 0xDA.
        assert_eq!(v.to_be_bytes(), [0xDA, 0x42]);
        assert_eq!(v.middle().inner().x(), u2::new(0b11));
        assert_eq!(v.middle().z(), u4::new(0xA));
        assert_eq!(v.w(), 0x42);
    }

    // ---------------------------------------------------------------------------
    // Byte order matrix.
    // ---------------------------------------------------------------------------

    #[bitfield(u32, bytes = big)]
    #[derive(Clone, Copy)]
    struct BeWord {
        #[bits(0..=31)]
        v: u32,
    }

    #[bitfield(u32, bytes = little)]
    #[derive(Clone, Copy)]
    struct LeWord {
        #[bits(0..=31)]
        v: u32,
    }

    #[test]
    fn byte_order_controls_serialized_bytes() {
        use bnb::{Bitfield, ByteOrder};
        let be = BeWord::from_raw(0x0102_0304);
        let le = LeWord::from_raw(0x0102_0304);
        assert_eq!(be.to_be_bytes(), [0x01, 0x02, 0x03, 0x04]);
        assert_eq!(le.to_le_bytes(), [0x04, 0x03, 0x02, 0x01]);
        // The inherent *_bytes helpers are order-agnostic; the declared order is the
        // codec default (used by binrw and the `Bitfield` seam).
        assert_eq!(<BeWord as Bitfield>::BYTE_ORDER, ByteOrder::Big);
        assert_eq!(<LeWord as Bitfield>::BYTE_ORDER, ByteOrder::Little);
    }

    // ---------------------------------------------------------------------------
    // Enums: exhaustive, catch-all, and the contract for neither.
    // ---------------------------------------------------------------------------

    #[derive(BitEnum, Clone, Copy, PartialEq, Eq, Debug)]
    #[bit_enum(u2)]
    enum Exhaustive {
        Zero,
        One,
        Two,
        Three,
    } // all 4 values of a 2-bit field

    #[derive(BitEnum, Clone, Copy, PartialEq, Eq, Debug)]
    #[bit_enum(u2)]
    enum WithCatch {
        Zero,

        One,

        #[catch_all]
        Rest(u2),
    }

    #[derive(BitEnum, Clone, Copy, PartialEq, Eq, Debug)]
    #[bit_enum(u2, closed)]
    enum Incomplete {
        Zero,
        One,
    } // 2 of 4 named, `closed`: an out-of-set discriminant is a contract violation

    #[test]
    fn exhaustive_enum_round_trips_every_value() {
        for v in 0u128..4 {
            assert_eq!(Exhaustive::from_bits(v).into_bits(), v);
        }
    }

    #[test]
    fn from_bits_ignores_bits_above_the_enum_width() {
        // `Bits::from_bits` is public; stray high bits must not reach the discriminant match
        // (an exhaustive enum's match has no arm for them and would panic).
        assert_eq!(Exhaustive::from_bits(0b110), Exhaustive::Two);
        assert_eq!(Exhaustive::from_bits(u128::MAX), Exhaustive::Three);
        assert_eq!(WithCatch::from_bits(0b111), WithCatch::Rest(u2::new(3)));
        assert_eq!(Incomplete::from_bits(0b101), Incomplete::One);
    }

    #[test]
    fn catch_all_preserves_every_unrepresented_value() {
        assert_eq!(WithCatch::from_bits(0), WithCatch::Zero);
        assert_eq!(WithCatch::from_bits(2), WithCatch::Rest(u2::new(2)));
        assert_eq!(WithCatch::from_bits(3), WithCatch::Rest(u2::new(3)));
        assert_eq!(WithCatch::Rest(u2::new(3)).into_bits(), 3);
    }

    #[test]
    #[should_panic(expected = "no variant for discriminant")]
    fn non_exhaustive_without_catch_all_panics_on_the_gap() {
        // Documented contract: `#[bit_enum(.., closed)]` asserts a closed set; a value
        // with no variant is a declaration bug and surfaces loudly on the infallible path.
        let _ = Incomplete::from_bits(2);
    }

    // Byte-aligned enums additionally get `From`/`TryFrom` against the primitive
    // (the `num_enum` parity).

    // Non-contiguous, with a catch-all: the `num_enum(catch_all)` shape — both
    // directions are infallible `From`.
    #[derive(BitEnum, Clone, Copy, PartialEq, Eq, Debug)]
    #[bit_enum(u8)]
    #[repr(u8)]
    enum VendorId {
        Acme = 1,

        Globex = 7,

        Initech = 200,

        #[catch_all]
        Unknown(u8),
    }

    // A closed set (`closed`): named values with gaps, no catch-all, so primitive ->
    // enum is a checked `TryFrom`.
    #[derive(BitEnum, Clone, Copy, PartialEq, Eq, Debug)]
    #[bit_enum(u16, bytes = big, closed)]
    #[repr(u16)]
    enum Sparse16 {
        A = 0,
        B = 9,
        C = 600,
    }

    #[test]
    fn catch_all_enum_converts_both_ways_infallibly() {
        // Enum -> primitive.
        assert_eq!(u8::from(VendorId::Globex), 7);
        assert_eq!(u8::from(VendorId::Unknown(99)), 99);
        // primitive -> enum is total: known named, unknown preserved losslessly.
        assert_eq!(VendorId::from(7u8), VendorId::Globex);
        assert_eq!(VendorId::from(99u8), VendorId::Unknown(99));
        // Round-trips across the whole domain — what the hand-written test used to do.
        for byte in 0u8..=255 {
            assert_eq!(u8::from(VendorId::from(byte)), byte);
        }
    }

    #[test]
    fn no_catch_all_enum_uses_checked_try_from() {
        assert_eq!(u16::from(Sparse16::B), 9);
        assert_eq!(Sparse16::try_from(600u16), Ok(Sparse16::C));
        let err = Sparse16::try_from(5u16).unwrap_err();
        assert_eq!(err.value, 5);
        assert_eq!(err.type_name, "Sparse16");
        assert_eq!(
            err.to_string(),
            "Sparse16 has no variant for discriminant 5"
        );
    }

    // ---------------------------------------------------------------------------
    // UInt boundaries and error paths.
    // ---------------------------------------------------------------------------

    #[test]
    fn uint_boundaries() {
        assert_eq!(u4::MIN.value(), 0);
        assert_eq!(u4::MAX.value(), 15);
        assert_eq!(u24::MAX.value(), 0xFF_FFFF);
        assert!(u4::try_new(15).is_ok());
        assert!(u4::try_new(16).is_err());
    }

    #[test]
    fn error_messages_are_informative() {
        let e = u4::try_new(99).unwrap_err();
        assert_eq!(e, bnb::WidthError::ValueTooLarge { value: 99, bits: 4 });
        assert_eq!(e.to_string(), "value 99 does not fit in 4 bits");
    }
}
