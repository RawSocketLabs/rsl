//! `count`: a `#[br(count = <expr>)]` `Vec<T>` field reads
//! `expr` elements (the expr may name an earlier field); encode writes them all.
//! A count-bearing message is variable-length, so it implements `BitDecode`/
//! `BitEncode` but **not** `FixedBitLen`. Here the count is stored explicitly.

mod macro_ {

    use bnb::{FixedBitLen, bin, u4, u12};

    /// Packed four-bit elements with a count measured in elements.
    #[bin(big)]
    #[derive(Debug, PartialEq, Eq)]
    struct Nibbles {
        /// Number of four-bit values to decode.
        n: u8,

        /// Nibbles in wire order, packed two per byte.
        #[br(count = n)]
        items: Vec<u4>,
    }

    #[test]
    fn a_counted_vec_of_sub_byte_values_holds_each_of_them() {
        let wire = [3, 0x12, 0x30];
        let got = Nibbles::decode_exact(&wire).unwrap();
        assert_eq!(got.items, [u4::new(1), u4::new(2), u4::new(3)]);
        assert_eq!(got.to_bytes().unwrap(), wire);
    }

    #[test]
    fn a_run_of_wire_lengths_decodes_each_as_set() {
        use bnb::{BitDecode, BitReader, WireLen};

        let run =
            <WireLen<u16> as BitDecode>::decode_vec(&mut BitReader::new(&[0, 1, 0, 2]), 2).unwrap();
        assert!(matches!(run[..], [WireLen::Set(1), WireLen::Set(2)]));
    }

    /// Counted byte payload starting twelve bits into the message.
    #[bin]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct Msg {
        /// Four-bit tag preceding the count.
        tag: u4,

        /// Declared number of data bytes.
        n: u8,

        /// Payload bytes beginning at bit offset twelve.
        #[br(count = n)]
        data: Vec<u8>,
    }

    #[test]
    fn count_drives_leaf_vec() {
        let m = Msg {
            tag: u4::new(0x5),
            n: 3,
            data: vec![0xAA, 0xBB, 0xCC],
        };
        let bytes = m.to_bytes().unwrap();
        let decoded = Msg::decode_exact(&bytes).unwrap();
        assert_eq!(decoded, m);
        assert_eq!(decoded.data.len(), 3);
    }

    #[test]
    fn count_zero_reads_empty() {
        let m = Msg {
            tag: u4::new(0),
            n: 0,
            data: vec![],
        };
        let bytes = m.to_bytes().unwrap();
        assert_eq!(Msg::decode_exact(&bytes).unwrap(), m);
    }

    /// Fixed-width element of a counted table.
    #[bin]
    #[derive(Debug, PartialEq, Eq, Clone, Copy)]
    struct Record {
        /// Leading four bits of the record.
        a: u4,

        /// Remaining twelve bits of the record.
        b: u12,
    }

    /// Counted records beginning at a non-byte-aligned offset.
    #[bin]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct Table {
        /// Four-bit header before the record count.
        flags: u4,

        /// Number of records to decode.
        count: u8,

        /// Consecutive sixteen-bit records.
        #[br(count = count)]
        #[nested]
        records: Vec<Record>,
    }

    #[test]
    fn count_drives_nested_vec() {
        let t = Table {
            flags: u4::new(0xF),
            count: 2,
            records: vec![
                Record {
                    a: u4::new(1),
                    b: u12::new(2),
                },
                Record {
                    a: u4::new(3),
                    b: u12::new(4),
                },
            ],
        };
        let bytes = t.to_bytes().unwrap();
        assert_eq!(Table::decode_exact(&bytes).unwrap(), t);
    }

    #[test]
    fn fixed_record_is_fixed_len_but_table_is_not() {
        // A fixed element type implements FixedBitLen...
        assert_eq!(<Record as FixedBitLen>::BIT_LEN, 16);
        // ...while the count-bearing Table does not (asserted at compile time by the
        // absence of a FixedBitLen impl; see trybuild ui/bin_count_not_fixed).
    }
}
