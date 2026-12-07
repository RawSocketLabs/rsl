//! Const-context proof of the generated accessors and the `repr(transparent)`
//! layout guarantee.
//!
//! Every getter/`with_*`/`set_*` here is exercised inside a `const` item or
//! block, which is the only real proof of const-ness — a passing runtime call
//! proves nothing. The runtime tests then re-check the same values so a
//! const-eval shortcut can't diverge from the runtime path, and lock the packed
//! layouts (the const rework must not move a single bit).

mod macro_ {

    use bnb::{BitEnum, bitfield, bitflags, u1, u2, u3, u4, u7, u20, u24, u127};
    use core::mem::{align_of, size_of};

    // ---------------------------------------------------------------------------
    // Odd widths (u1/u2/u7/u20/u24), msb, and const setters.
    // ---------------------------------------------------------------------------

    /// Uneven-width fields read and written during constant evaluation.
    #[bitfield(u32, bits = msb)]
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    struct Odd {
        /// Single most significant bit.
        a: u1,

        /// Seven bits completing the first byte.
        b: u7,

        /// Twenty-bit middle field.
        c: u20,

        /// First trailing pair of bits.
        d: u2,

        /// Least significant pair of bits.
        e: u2,
    }

    const ODD: Odd = Odd::new()
        .with_a(u1::new(1))
        .with_b(u7::new(0x55))
        .with_c(u20::new(0xABCDE))
        .with_d(u2::new(3))
        .with_e(u2::new(0));

    const _: () = {
        assert!(ODD.a().value() == 1);
        assert!(ODD.b().value() == 0x55);
        assert!(ODD.c().value() == 0xABCDE);
        assert!(ODD.d().value() == 3);
        assert!(ODD.e().value() == 0);
        // In-place setters work on a `mut` binding in const eval.
        let mut m = ODD;
        m.set_c(u20::new(1));
        assert!(m.c().value() == 1);
        assert!(m.a().value() == 1); // neighbors untouched
        assert!(m.d().value() == 3);
    };

    #[test]
    fn odd_widths_layout_is_unchanged() {
        // a@31 | b@24 | c@4 | d@2 | e@0 — the exact packing from before the
        // const rework.
        assert_eq!(ODD.to_raw(), 0xD5AB_CDEC);
        assert_eq!(Odd::from_raw(0xD5AB_CDEC), ODD);
    }

    // ---------------------------------------------------------------------------
    // u24, lsb order, and manual `#[bits(A..=B)]` ranges.
    // ---------------------------------------------------------------------------

    /// LSB-first word exercising constant field accessors.
    #[bitfield(u32, bits = lsb)]
    #[derive(Clone, Copy)]
    struct Lsb {
        /// Low 24 bits.
        lo: u24,

        /// Bit immediately above the low field.
        flag: bool,

        /// Remaining seven high bits.
        rest: u7,
    }

    const LSB: Lsb = Lsb::new().with_lo(u24::new(0x00BE_EF42)).with_flag(true);
    const _: () = {
        assert!(LSB.lo().value() == 0x00BE_EF42);
        assert!(LSB.flag());
        assert!(LSB.rest().value() == 0);
    };

    /// Constant accessors generated from explicit nibble ranges.
    #[bitfield(u8)]
    #[derive(Clone, Copy)]
    struct Ranged {
        /// Bits zero through three.
        #[bits(0..=3)]
        lo: u4,

        /// Bits four through seven.
        #[bits(4..=7)]
        hi: u4,
    }

    const RANGED: Ranged = Ranged::new().with_lo(u4::new(0xA)).with_hi(u4::new(0x5));
    const _: () = {
        assert!(RANGED.lo().value() == 0xA);
        assert!(RANGED.hi().value() == 0x5);
    };

    #[test]
    fn lsb_and_ranged_layouts_are_unchanged() {
        assert_eq!(LSB.to_raw(), 0x01BE_EF42);
        assert_eq!(RANGED.to_raw(), 0x5A);
    }

    // ---------------------------------------------------------------------------
    // Enum fields: exhaustive, catch-all (materialized in const), and bool.
    // ---------------------------------------------------------------------------

    /// Exhaustive direction code usable in constant expressions.
    #[derive(BitEnum, Clone, Copy, PartialEq, Eq, Debug)]
    #[bit_enum(u2)]
    enum Quad {
        /// North direction.
        N = 0,

        /// East direction.
        E = 1,

        /// South direction.
        S = 2,

        /// West direction.
        W = 3,
    }

    /// Mode preserving unnamed bit patterns through a catch-all.
    #[derive(BitEnum, Clone, Copy, PartialEq, Eq, Debug)]
    #[bit_enum(u3)]
    enum Mode {
        /// Inactive mode, implicitly assigned zero because this catch-all enum uses automatic
        /// numbering.
        Idle,

        /// Running mode.
        Run,

        /// Preserve an unrecognized raw discriminant.
        #[catch_all]
        Other(u3),
    }

    /// Closed two-bit enum with one unassigned value. Reading that code during constant
    /// evaluation fails compilation.
    #[derive(BitEnum, Clone, Copy, PartialEq, Eq, Debug)]
    #[bit_enum(u2, closed)]
    enum Tri {
        /// Low setting.
        Lo = 0,

        /// Intermediate setting.
        Mid = 1,

        /// High setting, the greatest valid code.
        Hi = 2,
    }

    /// Packed control byte combining exhaustive, open and closed enum getters.
    #[bitfield(u8, bits = msb)]
    #[derive(Clone, Copy)]
    struct Ctl {
        /// Exhaustive direction code.
        quad: Quad,

        /// Single enable bit.
        on: bool,

        /// Mode code including its open fallback.
        mode: Mode,

        /// Closed three-case code.
        tri: Tri,
    }

    const CTL: Ctl = Ctl::new()
        .with_quad(Quad::S)
        .with_on(true)
        .with_mode(Mode::Run)
        .with_tri(Tri::Hi);

    const _: () = {
        assert!(matches!(CTL.quad(), Quad::S));
        assert!(CTL.on());
        assert!(matches!(CTL.mode(), Mode::Run));
        assert!(matches!(CTL.tri(), Tri::Hi));
        // An unknown discriminant materializes the catch-all variant in const eval.
        let unknown = CTL.with_mode(Mode::Other(u3::new(0b110)));
        assert!(matches!(unknown.mode(), Mode::Other(v) if v.value() == 0b110));
    };

    #[test]
    fn enum_fields_round_trip_at_runtime() {
        assert_eq!(CTL.quad(), Quad::S);
        assert_eq!(CTL.mode(), Mode::Run);
        assert_eq!(CTL.tri(), Tri::Hi);
        // quad@6 (S=2 → 10) | on@5 (1) | mode@2 (Run → 001) | tri@0 (Hi → 10)
        assert_eq!(CTL.to_raw(), 0b1010_0110);
    }

    // ---------------------------------------------------------------------------
    // Nested bitfield and nested flag-set fields read const through two levels.
    // ---------------------------------------------------------------------------

    /// Byte split into nibbles for nested constant access.
    #[bitfield(u8, bits = msb)]
    #[derive(Clone, Copy)]
    struct Inner {
        /// High nibble.
        hi: u4,

        /// Low nibble.
        lo: u4,
    }

    /// Nested flag set read during constant evaluation.
    #[bitflags(u8)]
    #[derive(Clone, Copy)]
    struct Fl {
        /// Readiness bit.
        ready: bool,

        /// Error indicator bit.
        error: bool,
    }

    /// Packed word combining a nested bitfield and flag set.
    #[bitfield(u32, bits = msb)]
    #[derive(Clone, Copy)]
    struct Outer {
        /// Nested pair of nibbles.
        inner: Inner,

        /// Nested flags stored beside the nibbles.
        flags: Fl,

        /// Remaining sixteen bits.
        tail: u16,
    }

    const OUTER: Outer = Outer::new()
        .with_inner(Inner::new().with_hi(u4::new(0xC)).with_lo(u4::new(0x3)))
        .with_flags(Fl::empty().with_ready(true))
        .with_tail(0xBEEF);

    const _: () = {
        assert!(OUTER.inner().hi().value() == 0xC);
        assert!(OUTER.inner().lo().value() == 0x3);
        assert!(OUTER.flags().ready());
        assert!(!OUTER.flags().error());
        assert!(OUTER.tail() == 0xBEEF);
        // Flag-set mutators are const too.
        let mut f = OUTER.flags();
        f.insert(Fl::ERROR);
        f.set(Fl::READY, false);
        assert!(f.error() && !f.ready());
    };

    #[test]
    fn nested_layout_is_unchanged() {
        assert_eq!(OUTER.to_raw(), 0xC301_BEEF);
    }

    // ---------------------------------------------------------------------------
    // Full-width and 127-bit fields on a u128 backing (the mask edge cases).
    // ---------------------------------------------------------------------------

    /// Single field spanning the entire 128-bit backing integer.
    #[bitfield(u128)]
    #[derive(Clone, Copy)]
    struct Full {
        /// All bits of the backing word.
        all: u128,
    }

    /// Boundary case placing one bit beside a 127-bit value.
    #[bitfield(u128, bits = msb)]
    #[derive(Clone, Copy)]
    struct Split {
        /// Single leading bit.
        head: u1,

        /// Remaining 127 bits.
        rest: u127,
    }

    const FULL: Full = Full::new().with_all(u128::MAX - 1);
    const SPLIT: Split = Split::new().with_head(u1::new(1)).with_rest(u127::new(7));
    const _: () = {
        assert!(FULL.all() == u128::MAX - 1);
        assert!(SPLIT.head().value() == 1);
        assert!(SPLIT.rest().value() == 7);
    };

    #[test]
    fn wide_layouts_are_unchanged() {
        assert_eq!(FULL.to_raw(), u128::MAX - 1);
        assert_eq!(SPLIT.to_raw(), (1u128 << 127) | 7);
    }

    // ---------------------------------------------------------------------------
    // Layout guarantee: a generated struct is repr(transparent) over its backing.
    // ---------------------------------------------------------------------------

    const _: () = {
        assert!(size_of::<Inner>() == size_of::<u8>() && align_of::<Inner>() == align_of::<u8>());
        assert!(size_of::<Ctl>() == size_of::<u8>() && align_of::<Ctl>() == align_of::<u8>());
        assert!(size_of::<Odd>() == size_of::<u32>() && align_of::<Odd>() == align_of::<u32>());
        assert!(size_of::<Outer>() == size_of::<u32>() && align_of::<Outer>() == align_of::<u32>());
        assert!(size_of::<Full>() == size_of::<u128>() && align_of::<Full>() == align_of::<u128>());
        // Flag sets get the same guarantee.
        assert!(size_of::<Fl>() == size_of::<u8>() && align_of::<Fl>() == align_of::<u8>());
    };

    // A u16 and a u64 backing, so every backing width is covered.
    /// Two byte-sized fields in a 16-bit word.
    #[bitfield(u16, bits = msb)]
    #[derive(Clone, Copy)]
    struct Half {
        /// Upper byte.
        a: u8,

        /// Lower byte.
        b: u8,
    }

    /// Two 32-bit fields in a single 64-bit word.
    #[bitfield(u64, bits = msb)]
    #[derive(Clone, Copy)]
    struct Wide {
        /// High half of the word.
        a: u32,

        /// Low half of the word.
        b: u32,
    }

    const _: () = {
        assert!(size_of::<Half>() == size_of::<u16>() && align_of::<Half>() == align_of::<u16>());
        assert!(size_of::<Wide>() == size_of::<u64>() && align_of::<Wide>() == align_of::<u64>());
        // Primitive-typed fields read/write const too.
        let h = Half::new().with_a(0x12).with_b(0x34);
        assert!(h.a() == 0x12 && h.b() == 0x34);
    };

    /// Custom seven-bit field using `impl_bits!` for the same constant conversions as built-in
    /// fields.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Percent(u7);

    bnb::impl_bits! {
        impl Bits for Percent {
            const BITS: u32 = 7;
            const fn into_bits(self) -> u128 {
                self.0.value() as u128
            }
            const fn from_bits(raw: u128) -> Self {
                Percent(u7::from_raw(raw.to_le_bytes()[0]))
            }
        }
    }

    /// Compose a user-defined field conversion with a boolean getter.
    #[bitfield(u8, bits = msb)]
    #[derive(Clone, Copy)]
    struct Gauge {
        /// Seven-bit user-defined field.
        pct: Percent,

        /// Remaining enable bit.
        on: bool,
    }

    const GAUGE: Gauge = Gauge::new().with_pct(Percent(u7::new(42))).with_on(true);
    const _: () = {
        assert!(GAUGE.pct().0.value() == 42);
        assert!(GAUGE.on());
    };

    #[test]
    fn impl_bits_field_layout_is_unchanged() {
        assert_eq!(GAUGE.to_raw(), (42 << 1) | 1);
    }

    /// Packed byte retaining its explicit C representation. The macro must omit its usual
    /// transparent representation because Rust cannot combine the two.
    #[bitfield(u8, bits = msb)]
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct UserRepr {
        /// High nibble.
        hi: u4,

        /// Low nibble.
        lo: u4,
    }

    #[test]
    fn user_supplied_repr_is_respected() {
        // With repr(C) on a single-int struct the size still matches; the point
        // is that the item compiles (two reprs would not).
        assert_eq!(size_of::<UserRepr>(), 1);
        let u = UserRepr::new().with_hi(u4::new(0xF));
        assert_eq!(u.to_raw(), 0xF0);
    }
}
