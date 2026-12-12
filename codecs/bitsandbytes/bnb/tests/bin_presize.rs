//! `to_bytes`/`to_canonical_bytes` of a **fixed-length** `#[bin]` message allocate their
//! output once, at its final size (the macro passes `FixedBitLen::BIT_LEN`), and write the
//! same bytes as an un-sized `BitWriter`. A variable-length message, or a lone
//! `#[derive(BitEncode)]`, has no `FixedBitLen`: its `to_bytes` reserves a size summed
//! from its fields (a `Vec`'s length times its element's width), which is exact whenever
//! every field's width is visible, and only a starting point otherwise.

// A consumer may forbid a lint outright. The size hint brings a trait into scope that a
// message whose fields all have a fixed width never uses (`Variable` below): generated code
// must neither trip this lint nor try to `allow` it, which `forbid` makes a hard error.
#![forbid(unused_imports)]

mod macro_ {
    use bnb::{BitEncode, BitError, BitWriter, FixedBitLen, Sink, bin, u4, u12};

    /// `value.to_bytes()`, checked against the un-sized reference; returns the bytes.
    macro_rules! sized {
        ($value:expr) => {{
            let value = $value;
            let bytes = value.to_bytes().unwrap();
            assert_eq!(bytes, unsized_bytes(&value, false));
            bytes
        }};
    }

    /// The reference encoding: the same fields through a writer that starts empty.
    fn unsized_bytes<T: BitEncode>(value: &T, canonical: bool) -> Vec<u8> {
        let mut w = BitWriter::with_layout(T::LAYOUT);
        if canonical {
            value.canonical_bit_encode(&mut w).unwrap();
        } else {
            value.bit_encode(&mut w).unwrap();
        }
        w.into_bytes()
    }

    /// Fixed-size record used to check the initial allocation.
    #[bin(big)]
    struct Fixed {
        /// Leading type word.
        kind: u16,

        /// Sequence number following the type.
        seq: u32,

        /// 64-bit source identifier.
        src: u64,

        /// 64-bit destination identifier.
        dst: u64,

        /// Fixed array completing the record.
        digest: [u8; 22],
    }

    #[test]
    fn fixed_message_encodes_into_one_exact_allocation() {
        let msg = Fixed {
            kind: 0x0102,
            seq: 0x0304_0506,
            src: 0x0708_090A_0B0C_0D0E,
            dst: 0x0F10_1112_1314_1516,
            digest: [0xA5; 22],
        };
        let bytes = msg.to_bytes().unwrap();
        assert_eq!(bytes, unsized_bytes(&msg, false));
        assert_eq!(bytes.len(), 44);
        // A buffer that had to grow would hold 64 bytes: 8, 16, 32, 64.
        assert_eq!(bytes.capacity(), bytes.len(), "allocated once, exactly");
    }

    /// Little-endian packed record used to compare canonical and verbatim sizing.
    #[bin(little, bits = lsb)]
    struct Canon {
        /// Leading four bits.
        tag: u4,

        /// Twelve reserved bits with a canonical value of zero.
        #[reserved]
        spare: u12,

        /// 32-bit length word.
        len: u32,

        /// Reserved 64-bit field whose canonical value is all ones.
        #[reserved_with(0xFFFF_FFFF_FFFF_FFFF_u64)]
        ones: u64,
    }

    #[test]
    fn canonical_bytes_are_sized_the_same_way() {
        let msg = Canon {
            tag: u4::new(0x9),
            spare: u12::new(0xABC),
            len: 0x0102_0304,
            ones: 7,
        };
        let verbatim = msg.to_bytes().unwrap();
        assert_eq!(verbatim, unsized_bytes(&msg, false));
        assert_eq!(verbatim.capacity(), 14);
        let canonical = msg.to_canonical_bytes().unwrap();
        assert_eq!(canonical, unsized_bytes(&msg, true));
        assert_ne!(canonical, verbatim);
        assert_eq!(canonical.capacity(), 14);
    }

    /// Twelve-bit message whose size hint rounds up to the two bytes occupied by the padded
    /// output.
    #[bin(big)]
    struct Sub {
        /// Leading nibble.
        a: u4,

        /// Nibble completing the first byte.
        b: u4,

        /// Trailing nibble requiring a second byte.
        c: u4,
    }

    #[test]
    fn a_partial_last_byte_is_counted() {
        assert_eq!(<Sub as FixedBitLen>::BIT_LEN, 12);
        let msg = Sub {
            a: u4::new(1),
            b: u4::new(2),
            c: u4::new(3),
        };
        let bytes = msg.to_bytes().unwrap();
        assert_eq!(bytes, [0x12, 0x30]);
        assert_eq!(bytes.capacity(), 2);
    }

    /// Message whose counted payload contributes to the size hint.
    #[bin(big)]
    struct Variable {
        /// Bytes following the one-byte count.
        #[brw(count_prefix = u8)]
        body: Vec<u16>,

        /// Fixed-width value following the variable payload.
        tail: u32,
    }

    #[test]
    fn variable_message_bytes_are_unchanged() {
        let msg = Variable {
            body: (0..40).collect(),
            tail: 0xDEAD_BEEF,
        };
        let bytes = msg.to_bytes().unwrap();
        assert_eq!(bytes, unsized_bytes(&msg, false));
        assert_eq!(bytes.len(), 85);
        // The count prefix, forty two-byte elements and the tail, reserved before writing;
        // a buffer that grew would hold 128.
        assert_eq!(bytes.capacity(), 85, "allocated once, exactly");
    }

    /// A byte-framed integer list plus a trailing byte.
    #[bin(little)]
    struct Words {
        /// Five words need ten body bytes.
        #[brw(size_prefix = u16)]
        items: Vec<u16>,

        /// A field outside the region.
        tail: u8,
    }

    #[test]
    fn byte_framed_integers_reserve_prefix_body_and_tail() {
        let msg = Words {
            items: (1..=5).collect(),
            tail: 9,
        };
        let bytes = msg.to_bytes().unwrap();
        assert_eq!(bytes, [10, 0, 1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 9]);
        assert_eq!(bytes.capacity(), 13);
    }

    /// Fixed-width element used in the counted record run.
    #[bin(big)]
    #[derive(Clone)]
    struct Record {
        /// Element discriminator.
        kind: u16,

        /// Sequence value following the discriminator.
        seq: u32,
    }

    /// Message combining byte runs, fixed fields, repeated records and ignored state.
    #[bin(big, magic = 0x4844u16)]
    struct Mixed {
        /// Raw bytes following their 32-bit count.
        #[brw(count_prefix = u32)]
        blob: Vec<u8>,

        /// Fixed-size digest array.
        digest: [u8; 5],

        /// Records following their 16-bit element count.
        #[brw(count_prefix = u16)]
        records: Vec<Record>,

        /// In-memory scratch excluded from the wire-size hint.
        #[brw(ignore)]
        #[expect(dead_code, reason = "present on the struct, never encoded")]
        scratch: u64,
    }

    #[test]
    fn a_variable_message_reserves_every_field_it_can_see() {
        for (blob, records) in [(0, 0), (1, 1), (1000, 3), (7, 300)] {
            let bytes = sized!(Mixed {
                blob: vec![0x5A; blob],
                digest: [1, 2, 3, 4, 5],
                records: vec![Record { kind: 7, seq: 9 }; records],
                scratch: 0,
            });
            // Magic, both prefixes, the digest, then the runs.
            assert_eq!(bytes.len(), 2 + 4 + 5 + 2 + blob + 6 * records);
            assert_eq!(
                bytes.capacity(),
                bytes.len(),
                "{blob} bytes, {records} records"
            );
        }
    }

    /// Bare bitstream derive with twenty fixed bits before a byte run. The unaligned
    /// variable-size message has no fixed bit length.
    #[derive(BitEncode)]
    struct Bare {
        /// Initial nibble.
        a: u4,

        /// 16-bit field starting mid-byte.
        b: u16,

        /// Bytes appended after the twenty header bits.
        run: Vec<u8>,
    }

    #[test]
    fn a_lone_derive_reserves_too_and_counts_a_partial_byte() {
        let bytes = sized!(Bare {
            a: u4::new(0xA),
            b: 0xBCDE,
            run: vec![0x11; 9],
        });
        // 4 + 16 + 72 bits: twelve bytes, the last one half used.
        assert_eq!(bytes.len(), 12);
        assert_eq!(bytes.capacity(), 12);
    }

    /// Fields that are on the struct and not on the wire: the hint leaves them out.
    mod unwritten {
        use bnb::bin;
        use bnb::prelude::*;

        /// Message whose decode-only computed field contributes zero wire bytes.
        #[bin(big)]
        struct Derived {
            /// Wire selector used by the calculation.
            kind: u8,

            /// Twice the selector, calculated on decode and omitted from the wire on encode.
            #[br(calc = u32::from(kind) * 2)]
            #[expect(dead_code, reason = "decode-side only")]
            doubled: u32,

            /// Length-prefixed payload contributing to the size hint.
            #[brw(count_prefix = u8)]
            body: Vec<u8>,
        }

        /// Message with a second view of bytes already counted in the size hint.
        #[bin(big)]
        struct Peeked {
            /// Initial wire value.
            kind: u8,

            /// Value reread at bit zero with cursor restoration and omitted from the wire on
            /// encode.
            #[br(seek = 0usize.bytes(), restore_position)]
            again: u32,

            /// Length-prefixed payload following the header.
            #[brw(count_prefix = u8)]
            body: Vec<u8>,
        }

        #[test]
        fn a_field_that_writes_nothing_is_not_in_the_size() {
            let derived = Derived {
                kind: 7,
                doubled: 14,
                body: vec![0x33; 20],
            };
            let bytes = derived.to_bytes().unwrap();
            assert_eq!(bytes.len(), 22);
            assert_eq!(bytes.capacity(), 22, "`br(calc)`");

            let peeked = Peeked {
                kind: 7,
                again: 0,
                body: vec![0x33; 20],
            };
            let bytes = peeked.to_bytes().unwrap();
            assert_eq!(bytes.len(), 22);
            assert_eq!(bytes.capacity(), 22, "`restore_position`");
        }
    }

    /// Write-only parent containing a nested variable-length record.
    #[bin(big, write_only)]
    struct Outer {
        /// Fixed word preceding the nested value.
        head: u16,

        /// Variable-length message contributing zero bytes to the initial size hint.
        inner: Variable,
    }

    #[test]
    fn a_field_the_hint_cannot_size_only_makes_the_buffer_grow() {
        let bytes = sized!(Outer {
            head: 0x0102,
            inner: Variable {
                body: (0..40).collect(),
                tail: 0xDEAD_BEEF,
            },
        });
        assert_eq!(bytes.len(), 87);
        assert!(bytes.capacity() >= 87);
    }

    /// Encodes, but has no `FixedBitLen`: a write-only parent must not start asking for one.
    struct EncodeOnly(u8);

    impl BitEncode for EncodeOnly {
        fn bit_encode<K: Sink>(&self, w: &mut K) -> Result<(), BitError> {
            w.write(self.0)
        }
    }

    /// Parent exercising a nested encoder without a `FixedBitLen` implementation.
    #[bin(big, write_only)]
    struct WriteOnly {
        /// Leading fixed word.
        head: u16,

        /// Nested encode-only value.
        inner: EncodeOnly,
    }

    #[test]
    fn write_only_message_needs_no_fixed_length() {
        let msg = WriteOnly {
            head: 0x0102,
            inner: EncodeOnly(3),
        };
        assert_eq!(msg.to_bytes().unwrap(), [1, 2, 3]);
    }
}
