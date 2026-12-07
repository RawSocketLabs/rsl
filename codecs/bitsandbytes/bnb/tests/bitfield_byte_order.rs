//! `#[bitfield]` standalone serialization honors the **declared** `bytes = big|little`:
//! `to_bytes`/`from_bytes` use it, while the endianness-explicit
//! `to_be_bytes`/`to_le_bytes` ignore it (an override). Same logical value, declared two
//! ways, gives two wire encodings — the proof that the byte-order knob is observable.

mod macro_ {

    use bnb::{bitfield, u4};

    /// Packs the first nibble at the high end and serializes the word in big-endian order.
    #[bitfield(u16, bits = msb, bytes = big)]
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    struct Be {
        /// First declared nibble, placed in the high four bits.
        hi: u4,

        /// Middle byte spanning the serialized byte boundary.
        mid: u8,

        /// Last declared nibble, placed in the low four bits.
        lo: u4,
    }

    /// Packs the first nibble at the high end and serializes the word in little-endian order.
    #[bitfield(u16, bits = msb, bytes = little)]
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    struct Le {
        /// First declared nibble, placed in the high four bits.
        hi: u4,

        /// Middle byte spanning the serialized byte boundary.
        mid: u8,

        /// Last declared nibble, placed in the low four bits.
        lo: u4,
    }

    fn be() -> Be {
        Be::new()
            .with_hi(u4::new(0xA))
            .with_mid(0xBC)
            .with_lo(u4::new(0xD))
    }
    fn le() -> Le {
        Le::new()
            .with_hi(u4::new(0xA))
            .with_mid(0xBC)
            .with_lo(u4::new(0xD))
    }

    #[test]
    fn to_bytes_uses_the_declared_big_order() {
        assert_eq!(be().to_bytes(), [0xAB, 0xCD]);
    }

    #[test]
    fn to_bytes_uses_the_declared_little_order() {
        // Same logical value (0xABCD) as `Be`, but declared little-endian.
        assert_eq!(le().to_bytes(), [0xCD, 0xAB]);
    }

    #[test]
    fn from_bytes_inverts_to_bytes_in_the_declared_order() {
        assert_eq!(Be::from_bytes(be().to_bytes()), be());
        assert_eq!(Le::from_bytes(le().to_bytes()), le());
    }

    #[test]
    fn explicit_endian_methods_ignore_the_declaration() {
        // to_be_bytes/to_le_bytes are the override: they emit the named endianness
        // regardless of the struct's declared `bytes =`.
        assert_eq!(le().to_be_bytes(), [0xAB, 0xCD]);
        assert_eq!(be().to_le_bytes(), [0xCD, 0xAB]);
        // …and their from_* counterparts likewise.
        assert_eq!(Be::from_le_bytes([0xCD, 0xAB]), be());
        assert_eq!(Le::from_be_bytes([0xAB, 0xCD]), le());
    }

    /// Word packed from the low nibble up, then serialized big-endian. Bit packing and byte
    /// serialization are independent.
    #[bitfield(u16, bits = lsb, bytes = big)]
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    struct LsbBe {
        /// First declared nibble, placed in the low four bits.
        hi: u4,

        /// Middle byte spanning the serialized byte boundary.
        mid: u8,

        /// Last declared nibble, placed in the high four bits.
        lo: u4,
    }
    /// Packs the first nibble at the low end and serializes the word in little-endian order.
    #[bitfield(u16, bits = lsb, bytes = little)]
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    struct LsbLe {
        /// First declared nibble, placed in the low four bits.
        hi: u4,

        /// Middle byte spanning the serialized byte boundary.
        mid: u8,

        /// Last declared nibble, placed in the high four bits.
        lo: u4,
    }

    #[test]
    fn bit_and_byte_order_compose_independently() {
        // msb packing -> raw 0xABCD; lsb packing (first field low) -> raw 0xDBCA.
        assert_eq!(be().to_raw(), 0xABCD);
        let lsb = LsbBe::new()
            .with_hi(u4::new(0xA))
            .with_mid(0xBC)
            .with_lo(u4::new(0xD));
        assert_eq!(lsb.to_raw(), 0xDBCA);

        // The four (bits × bytes) corners give four distinct wire encodings via `to_bytes`.
        let lsb_le = LsbLe::new()
            .with_hi(u4::new(0xA))
            .with_mid(0xBC)
            .with_lo(u4::new(0xD));
        assert_eq!(be().to_bytes(), [0xAB, 0xCD]); // msb / be
        assert_eq!(le().to_bytes(), [0xCD, 0xAB]); // msb / le
        assert_eq!(lsb.to_bytes(), [0xDB, 0xCA]); // lsb / be
        assert_eq!(lsb_le.to_bytes(), [0xCA, 0xDB]); // lsb / le
    }
}
