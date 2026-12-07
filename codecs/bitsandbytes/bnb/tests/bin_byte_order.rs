//! `big`/`little` byte order. Byte order is applied to
//! byte-multiple field values (binrw applies it only to byte-multiple types); the
//! default is big-endian (network order). Sub-byte fields are unaffected.

mod macro_ {

    use bnb::{bin, bitfield, bitflags, u4, u12};

    /// Big-endian reference for two consecutive integer widths.
    #[bin(big)]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct BeWord {
        /// Sixteen-bit leading word, high byte first.
        value: u16,

        /// Thirty-two-bit trailing word, high byte first.
        big: u32,
    }

    /// Little-endian counterpart used for byte-for-byte comparison.
    #[bin(little)]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct LeWord {
        /// Sixteen-bit leading word, low byte first.
        value: u16,

        /// Thirty-two-bit trailing word, low byte first.
        big: u32,
    }

    #[test]
    fn byte_order_visible_on_the_wire() {
        let be = BeWord {
            value: 0x1234,
            big: 0xAABB_CCDD,
        };
        assert_eq!(be.to_bytes().unwrap(), [0x12, 0x34, 0xAA, 0xBB, 0xCC, 0xDD]);

        let le = LeWord {
            value: 0x1234,
            big: 0xAABB_CCDD,
        };
        assert_eq!(le.to_bytes().unwrap(), [0x34, 0x12, 0xDD, 0xCC, 0xBB, 0xAA]);

        assert_eq!(BeWord::decode_exact(&be.to_bytes().unwrap()).unwrap(), be);
        assert_eq!(LeWord::decode_exact(&le.to_bytes().unwrap()).unwrap(), le);
    }

    /// Little-endian words starting four bits past the byte boundary.
    #[bin(little)]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct LeStraddle {
        /// Four bits that shift both following words off the byte boundary.
        tag: u4,

        /// First unaligned little-endian word.
        value: u16,

        /// Second unaligned little-endian word.
        word: u32,
    }

    #[test]
    fn little_endian_straddling_round_trips() {
        let f = LeStraddle {
            tag: u4::new(0x5),
            value: 0x1234,
            word: 0xAABB_CCDD,
        };
        assert_eq!(LeStraddle::decode_exact(&f.to_bytes().unwrap()).unwrap(), f);
    }

    /// Sub-byte fields whose packing stays the same under little-endian byte order.
    #[bin(little)]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct SubByte {
        /// Leading four bits of the packed value.
        a: u4,

        /// Following twelve bits, spanning two bytes.
        b: u12,
    }

    /// Register whose little-endian bytes must match when serialized alone or inside a message.
    #[bitfield(u16, bytes = little)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct LeReg {
        /// High byte of the register value.
        hi: u8,

        /// Low byte of the register value.
        lo: u8,
    }

    /// Sixteen-bit register serialized high byte first.
    #[bitfield(u16, bytes = big)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct BeReg {
        /// High byte of the register value.
        hi: u8,

        /// Low byte of the register value.
        lo: u8,
    }

    /// Two flags in different octets of a little-endian register.
    #[bitflags(u16, bytes = little)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct LeFlags {
        /// First flag, assigned bit zero.
        a: bool,

        /// Second flag, explicitly assigned bit nine.
        #[flag(9)]
        b: bool,
    }

    /// Big-endian outer message carrying little-endian register types.
    #[bin(big)]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct BigCarriesLittle {
        /// One-byte header before the registers.
        tag: u8,

        /// Register serialized in its own little-endian order.
        reg: LeReg,

        /// Flag mask serialized in its own little-endian order.
        flags: LeFlags,
    }

    /// Little-endian message carrying a big-endian register.
    #[bin(little)]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct LittleCarriesBig {
        /// Register serialized in its own big-endian order.
        reg: BeReg,

        /// Scalar serialized in the outer little-endian order.
        word: u16,
    }

    /// Little-endian register at a four-bit offset in a big-endian message.
    #[bin(big)]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct StraddledLittle {
        /// Leading nibble that shifts the register off byte alignment.
        tag: u4,

        /// Register whose little-endian representation crosses byte boundaries.
        reg: LeReg,

        /// Final four bits completing the last byte.
        pad: u4,
    }

    #[test]
    fn nested_bitfield_keeps_its_declared_byte_order() {
        let reg = LeReg::from_raw(0xABCD);
        assert_eq!(reg.to_le_bytes(), [0xCD, 0xAB]);
        let flags = LeFlags::A | LeFlags::B;
        let m = BigCarriesLittle {
            tag: 0x01,
            reg,
            flags,
        };
        let wire = m.to_bytes().unwrap();
        assert_eq!(wire, [0x01, 0xCD, 0xAB, 0x01, 0x02]);
        assert_eq!(BigCarriesLittle::decode_exact(&wire).unwrap(), m);

        let m = LittleCarriesBig {
            reg: BeReg::from_raw(0xABCD),
            word: 0x1234,
        };
        let wire = m.to_bytes().unwrap();
        assert_eq!(wire, [0xAB, 0xCD, 0x34, 0x12]);
        assert_eq!(LittleCarriesBig::decode_exact(&wire).unwrap(), m);

        // At a sub-byte offset the swap still applies to the value's 16 bits.
        let m = StraddledLittle {
            tag: u4::new(0xF),
            reg,
            pad: u4::new(0),
        };
        let wire = m.to_bytes().unwrap();
        assert_eq!(wire, [0xFC, 0xDA, 0xB0]);
        assert_eq!(StraddledLittle::decode_exact(&wire).unwrap(), m);
    }

    /// Big-endian message reading a little-endian register through a field mapping. The register
    /// retains its declared byte order.
    #[bin(big)]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct MappedLittle {
        /// Register value stored as an integer and converted through the little-endian register codec.
        #[br(map = |r: LeReg| r.to_raw())]
        #[bw(map = |v: &u16| LeReg::from_raw(*v))]
        raw: u16,
    }

    /// LSB-first little-endian message containing a big-endian register.
    #[bin(little, bits = lsb)]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct LsbCarriesBig {
        /// Nested register with its own byte order.
        reg: BeReg,

        /// Scalar that follows the layout of the outer message.
        word: u16,
    }

    #[test]
    fn declared_byte_order_holds_through_map_and_lsb_messages() {
        let m = MappedLittle { raw: 0xABCD };
        let wire = m.to_bytes().unwrap();
        assert_eq!(wire, [0xCD, 0xAB]);
        assert_eq!(MappedLittle::decode_exact(&wire).unwrap(), m);
        assert_eq!(
            MappedLittle::decode_exact(&wire).unwrap().raw,
            BigCarriesLittle::decode_exact(&[0x00, 0xCD, 0xAB, 0x00, 0x00])
                .unwrap()
                .reg
                .to_raw()
        );

        let m = LsbCarriesBig {
            reg: BeReg::from_raw(0xABCD),
            word: 0x1234,
        };
        let wire = m.to_bytes().unwrap();
        assert_eq!(wire, [0xAB, 0xCD, 0x34, 0x12]);
        assert_eq!(LsbCarriesBig::decode_exact(&wire).unwrap(), m);
    }

    #[test]
    fn sub_byte_fields_unaffected() {
        let f = SubByte {
            a: u4::new(0xA),
            b: u12::new(0x123),
        };
        assert_eq!(SubByte::decode_exact(&f.to_bytes().unwrap()).unwrap(), f);
    }
}
