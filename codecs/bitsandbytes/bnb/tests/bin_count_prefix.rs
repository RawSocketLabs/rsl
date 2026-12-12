//! `#[brw(count_prefix = <Ty>)]` — the length-prefixed count sugar (ROADMAP: findings
//! from the examples review, item 1). One directive on the `Vec` desugars to the
//! `#[br(temp)]` / `#[bw(calc = …)]` / `#[br(count = …)]` triad: the prefix is read into
//! a hidden local, sizes the `Vec`, and is recomputed from `len()` on write — derived,
//! never stored, can never drift. Encode is **checked**: an oversized collection is a
//! `BitError`, never a silently wrapped prefix.

mod macro_ {
    use bnb::bitstream::ErrorKind;
    use bnb::{bin, u4, u12};

    /// A collection measured in bytes, followed by a field outside the region.
    #[bin(little, bits = lsb)]
    #[derive(Debug, PartialEq)]
    struct Words {
        /// Each word contributes two bytes to the length.
        #[brw(size_prefix = u8)]
        values: Vec<u16>,

        /// Must never be borrowed by the list decoder.
        tail: u8,
    }

    #[test]
    fn size_prefix_counts_bytes_and_bounds_the_reader() {
        let words = Words {
            values: vec![0x1234, 0x5678],
            tail: 9,
        };
        let bytes = [4, 0x34, 0x12, 0x78, 0x56, 9];
        assert_eq!(words.to_bytes().unwrap(), bytes);
        assert_eq!(Words::decode_exact(&bytes).unwrap(), words);
        assert_eq!(Words::decode_exact(&[0, 9]).unwrap().tail, 9);
        let err = Words::decode_exact(&[1, 2, 3]).unwrap_err();
        assert_eq!((err.at, err.field), (8, Some("values")));
        assert!(matches!(
            err.kind,
            ErrorKind::UnexpectedEof { remaining: 8, .. }
        ));
        let too_long = Words {
            values: vec![0; 128],
            tail: 9,
        };
        assert!(matches!(
            too_long.to_bytes().unwrap_err().kind,
            ErrorKind::CountOutOfRange {
                count: 256,
                bits: 8
            }
        ));
    }

    #[test]
    fn partial_list_can_retry_without_losing_the_next_message() {
        let bytes = [4u8, 1, 0, 2, 0, 7];
        for split in 1..bytes.len() {
            let mut buffer = bnb::BitBuf::new();
            buffer.push(&bytes[..split]).unwrap();
            assert!(matches!(
                buffer.try_pull::<Words>().unwrap_err().kind,
                ErrorKind::Incomplete { .. }
            ));
            buffer.push(&bytes[split..]).unwrap();
            buffer.push(&[0, 9]).unwrap();
            let message = buffer.try_pull::<Words>().unwrap();
            assert_eq!((message.values, message.tail), (vec![1, 2], 7));
            assert_eq!(buffer.try_pull::<Words>().unwrap().tail, 9);
        }
    }

    /// The sugar on a leaf `Vec<u8>` (sub-byte `tag` keeps the layout bit-aware).
    #[bin]
    #[derive(Debug, PartialEq)]
    struct Msg {
        /// Four-bit header preceding the length prefix.
        tag: u4,

        /// Payload preceded by a sixteen-bit element count.
        #[brw(count_prefix = u16)]
        items: Vec<u8>,
    }

    /// The same wire shape, hand-written — the desugar target.
    #[bin]
    #[derive(Debug, PartialEq)]
    struct Manual {
        /// Four-bit header preceding the length prefix.
        tag: u4,

        /// Count copied from the wire on read and computed from the payload on write.
        #[br(temp)]
        #[bw(calc = u16::try_from(self.items.len()).expect("test lengths fit"))]
        n: u16,

        /// Exactly the number of bytes selected by the count.
        #[br(count = n)]
        items: Vec<u8>,
    }

    #[test]
    fn round_trips_and_prefix_is_not_stored() {
        // A struct literal and the builder take no count argument — the prefix is invisible.
        let m = Msg {
            tag: u4::new(5),
            items: vec![0xAA, 0xBB, 0xCC],
        };
        let bytes = m.to_bytes().unwrap();
        let decoded = Msg::decode_exact(&bytes).unwrap();
        assert_eq!(decoded, m);

        let built = Msg::builder()
            .tag(u4::new(5))
            .items(vec![0xAA, 0xBB, 0xCC])
            .build()
            .unwrap();
        assert_eq!(built, m);
    }

    #[test]
    fn golden_bytes_and_byte_identity_with_the_manual_triad() {
        let sugar = Msg {
            tag: u4::new(0xF),
            items: vec![0xAA, 0xBB],
        };
        let manual = Manual {
            tag: u4::new(0xF),
            items: vec![0xAA, 0xBB],
        };
        let sugar_bytes = sugar.to_bytes().unwrap();
        assert_eq!(sugar_bytes, manual.to_bytes().unwrap());
        // tag(4) | count u16(16) | 2 elements — MSB packing: F, then 0x0002 straddling.
        assert_eq!(sugar_bytes, [0xF0, 0x00, 0x2A, 0xAB, 0xB0]);
    }

    #[test]
    fn zero_count_reads_empty() {
        let m = Msg {
            tag: u4::new(1),
            items: vec![],
        };
        let bytes = m.to_bytes().unwrap();
        let decoded = Msg::decode_exact(&bytes).unwrap();
        assert_eq!(decoded.items, [] as [u8; 0]);
    }

    /// An arbitrary-width prefix occupies its declared bits, not the backing width.
    #[bin]
    #[derive(Debug, PartialEq)]
    struct Packed {
        /// Four-bit header preceding the length prefix.
        tag: u4,

        /// Payload preceded by a twelve-bit element count.
        #[brw(count_prefix = u12)]
        items: Vec<u8>,
    }

    /// A checked message with independent count and application constraints.
    #[bin(big, validate_counts, validate = Checked::check)]
    #[derive(Debug, PartialEq)]
    struct Checked {
        /// Payload with a byte-wide count.
        #[brw(count_prefix = u8)]
        data: Vec<u8>,

        /// Separate sub-byte count.
        #[brw(count_prefix = u4)]
        tags: Vec<u8>,
    }

    impl Checked {
        fn check(&self) -> Result<(), &'static str> {
            if self.data.is_empty() {
                Err("empty")
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn count_validation_is_opt_in_and_composes_with_the_custom_check() {
        let build = |len| {
            Checked::builder()
                .data(vec![0; len])
                .tags(vec![0; 15])
                .build()
        };
        assert_eq!(
            build(256).unwrap_err(),
            bnb::BuilderError::invalid("data exceeds its wire length")
        );
        let mut valid = build(255).unwrap();
        assert!(valid.is_valid());
        valid.tags.push(0);
        assert_eq!(
            valid.validate().unwrap_err().to_string(),
            "tags exceeds its wire length"
        );
        assert_eq!(build(0).unwrap_err(), bnb::BuilderError::invalid("empty"));
        assert!(!Checked::decode_exact(&[0, 0]).unwrap().is_valid());
        assert!(
            Packed::builder()
                .tag(u4::new(1))
                .items(vec![1; 4096])
                .build()
                .is_ok()
        );
    }

    #[test]
    fn uint_prefix_is_bit_native() {
        let m = Packed {
            tag: u4::new(0xA),
            items: vec![0x11, 0x22],
        };
        let bytes = m.to_bytes().unwrap();
        // tag(4) + u12 count(12) = exactly 2 bytes before the elements: 0xA002.
        assert_eq!(bytes, [0xA0, 0x02, 0x11, 0x22]);
        assert_eq!(Packed::decode_exact(&bytes).unwrap(), m);
    }

    #[test]
    fn encode_overflow_is_checked_not_truncated() {
        /// Frame with a one-byte count used to check the maximum encodable length.
        #[bin]
        #[derive(Debug, PartialEq)]
        struct Tiny {
            /// Four-bit header preceding the length prefix.
            tag: u4,

            /// Payload whose length must fit in one byte.
            #[brw(count_prefix = u8)]
            items: Vec<u8>,
        }
        // 300 items: `as u8` would silently wrap to 44 — the sugar must refuse instead.
        let m = Tiny {
            tag: u4::new(0),
            items: vec![0u8; 300],
        };
        let err = m.to_bytes().unwrap_err();
        assert_eq!(
            err.kind,
            ErrorKind::CountOutOfRange {
                count: 300,
                bits: 8
            }
        );
        assert_eq!(err.field, Some("items"), "error names the user's field");
        assert_eq!(err.at, 4);
    }

    #[test]
    fn prefix_errors_name_the_collection() {
        let err = Msg::decode_exact(&[0]).unwrap_err();
        assert_eq!((err.at, err.field), (4, Some("items")));
        let err = Field::Name { text: vec![0; 256] }.to_bytes().unwrap_err();
        assert_eq!((err.at, err.field), (8, Some("text")));
    }

    /// The sugar in a tagged-union enum variant (the `tlv.rs` shape).
    #[bin(little)]
    #[derive(Debug, PartialEq)]
    enum Field {
        /// Name field containing a counted byte string.
        #[bin(magic = 0x01u8)]
        Name {
            /// Name bytes following the one-byte length.
            #[brw(count_prefix = u8)]
            text: Vec<u8>,
        },

        /// Age field with a single numeric payload.
        #[bin(magic = 0x02u8)]
        Age {
            /// Numeric value following the age discriminator.
            age: u8,
        },
    }

    #[test]
    fn enum_variant_prefix_round_trips() {
        let f = Field::Name {
            text: b"hi".to_vec(),
        };
        let bytes = f.to_bytes().unwrap();
        assert_eq!(bytes, [0x01, 0x02, b'h', b'i']);
        assert_eq!(Field::decode_exact(&bytes).unwrap(), f);
    }

    /// Nested `#[bin]` message elements compose with the sugar.
    #[bin]
    #[derive(Debug, PartialEq, Clone)]
    struct Record {
        /// First byte of the nested record.
        a: u8,

        /// Second byte of the nested record.
        b: u8,
    }

    /// Table of nested records with an on-wire row count.
    #[bin]
    #[derive(Debug, PartialEq)]
    struct Table {
        /// Four-bit header preceding the length prefix.
        tag: u4,

        /// Two-byte records preceded by their count.
        #[brw(count_prefix = u8)]
        #[nested]
        rows: Vec<Record>,
    }

    #[test]
    fn nested_elements_round_trip() {
        let t = Table {
            tag: u4::new(2),
            rows: vec![Record { a: 1, b: 2 }, Record { a: 3, b: 4 }],
        };
        let bytes = t.to_bytes().unwrap();
        assert_eq!(Table::decode_exact(&bytes).unwrap(), t);
    }

    /// The sugar composes with a per-element `ctx` forward (the `ctx_length.rs` shape).
    #[bin(read_only, ctx(columns: u8))]
    #[derive(Debug, PartialEq)]
    struct Row {
        /// One byte per column, with width supplied by the enclosing grid.
        #[br(count = columns)]
        values: Vec<u8>,
    }

    /// Rectangular byte grid with independently encoded row and column counts.
    #[bin(read_only)]
    #[derive(Debug, PartialEq)]
    struct Grid {
        /// Number of bytes per row.
        columns: u8,

        /// Rows preceded by their count, each decoded with the column count as context.
        #[brw(count_prefix = u8)]
        #[br(ctx { columns })]
        #[nested]
        rows: Vec<Row>,
    }

    #[test]
    fn composes_with_ctx_forwarding() {
        // columns=2, then prefix says 2 rows, each row reads `columns` bytes.
        let wire = [0x02, 0x02, 0x0A, 0x0B, 0x0C, 0x0D];
        let g = Grid::decode_exact(&wire).unwrap();
        assert_eq!(g.columns, 2);
        assert_eq!(g.rows.len(), 2);
        assert_eq!(g.rows[0].values, vec![0x0A, 0x0B]);
        assert_eq!(g.rows[1].values, vec![0x0C, 0x0D]);
    }

    /// Directional structs: decode-only and encode-only both carry the sugar.
    #[bin(read_only)]
    #[derive(Debug, PartialEq)]
    struct RxOnly {
        /// Four-bit header preceding the length prefix.
        tag: u4,

        /// Bytes read according to the one-byte count.
        #[brw(count_prefix = u8)]
        items: Vec<u8>,
    }

    /// Encoder for the wire format accepted by `RxOnly`.
    #[bin(write_only)]
    #[derive(Debug)]
    struct TxOnly {
        /// Four-bit header preceding the length prefix.
        tag: u4,

        /// Payload emitted after its one-byte count.
        #[brw(count_prefix = u8)]
        items: Vec<u8>,
    }

    #[test]
    fn read_only_and_write_only_work() {
        let tx = TxOnly {
            tag: u4::new(3),
            items: vec![0x42],
        };
        let bytes = tx.to_bytes().unwrap();
        let rx = RxOnly::decode_exact(&bytes).unwrap();
        assert_eq!(rx.items, vec![0x42]);
    }

    // ——— Adversarial: forged wire images (the sugar itself can't express a lying
    // count — that's the point — so hostile prefixes are built by hand). ———

    #[test]
    fn forged_over_count_is_a_graceful_eof() {
        // tag(4)=0 | u16 count = 5 | only 2 element bytes follow.
        let mut w = bnb::bitstream::BitWriter::new();
        w.write(u4::new(0)).unwrap();
        w.write(5u16).unwrap();
        w.write(0xAAu8).unwrap();
        w.write(0xBBu8).unwrap();
        let wire = w.into_bytes();
        let err = Msg::decode_exact(&wire).unwrap_err();
        assert!(
            matches!(err.kind, ErrorKind::UnexpectedEof { .. }),
            "got {err:?}"
        );
        assert_eq!(err.field, Some("items"));
    }

    #[test]
    fn forged_huge_count_does_not_preallocate() {
        // A u16::MAX count with no payload: the push-based loop hits EOF immediately
        // instead of pre-allocating 65535 elements.
        let mut w = bnb::bitstream::BitWriter::new();
        w.write(u4::new(0)).unwrap();
        w.write(u16::MAX).unwrap();
        let wire = w.into_bytes();
        let err = Msg::decode_exact(&wire).unwrap_err();
        assert!(matches!(err.kind, ErrorKind::UnexpectedEof { .. }));
    }

    #[test]
    fn forged_under_count_is_trailing_bytes() {
        // Count says 1, but two element bytes follow — decode_exact rejects the excess.
        let mut w = bnb::bitstream::BitWriter::new();
        w.write(u4::new(0)).unwrap();
        w.write(1u16).unwrap();
        w.write(0xAAu8).unwrap();
        w.write(0xBBu8).unwrap();
        let wire = w.into_bytes();
        let err = Msg::decode_exact(&wire).unwrap_err();
        assert!(
            matches!(err.kind, ErrorKind::TrailingBytes { .. }),
            "got {err:?}"
        );
    }
}

mod sized_lists {
    use bnb::{BitEncode, BitError, BitReader, BitWriter, ErrorKind, Sink, bin, u24};

    use bnb::codecs::prefixed::{read_list, write_list};

    /// Encode the absolute offset and increment a shared call counter.
    struct At;

    impl BitEncode for At {
        fn bit_encode<K: Sink>(&self, writer: &mut K) -> Result<(), BitError> {
            let calls = writer.scratch().unwrap().downcast_mut::<usize>().unwrap();
            *calls += 1;
            writer.write(u8::try_from(writer.bit_pos()).unwrap())
        }
    }

    #[test]
    fn list_body_observes_absolute_offsets_and_shared_state_once() {
        let mut writer = BitWriter::new().with_scratch(Box::new(0usize));
        writer.write(0xabu8).unwrap();
        write_list::<_, u16, _>(&[At, At], &mut writer).unwrap();
        assert_eq!(writer.scratch().unwrap().downcast_ref::<usize>(), Some(&2));
        assert_eq!(writer.into_bytes(), [0xab, 0, 2, 24, 32]);
    }

    #[test]
    fn invalid_list_never_commits_a_prefix() {
        let mut writer = BitWriter::new();
        let err = write_list::<_, u8, _>(&[Empty {}], &mut writer).unwrap_err();
        assert!(matches!(err.kind, ErrorKind::NoProgress));
        let err = write_list::<_, u8, _>(&[true], &mut writer).unwrap_err();
        assert!(matches!(err.kind, ErrorKind::NotByteAligned));
        assert_eq!(writer.bit_len(), 0);
        writer.write_bits(0, 1).unwrap();
        assert!(write_list::<_, u8, _>(&[1u8], &mut writer).is_err());
        assert_eq!(writer.bit_len(), 1);
    }

    /// Recursion must reuse a bounded cursor type at every list boundary.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Node {
        /// Children occupying the next region.
        #[brw(size_prefix = u8)]
        children: Vec<Node>,
    }

    #[test]
    fn recursive_lists_are_bounded_by_the_decode_budget() {
        let bytes = [2, 1, 0];
        let root = Node::decode_exact(&bytes).unwrap();
        assert_eq!(root.to_bytes().unwrap(), bytes);
        let deep: Vec<u8> = (0..=129).rev().collect();
        assert!(matches!(
            Node::decode_exact(&deep).unwrap_err().kind,
            ErrorKind::TooDeep
        ));
        assert!(Node::decode_exact(&[1, 1, 0]).is_err());
    }

    /// An item that decodes from no bits.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Empty {}

    #[test]
    fn item_that_consumes_nothing_is_an_error_not_an_endless_list() {
        let mut reader = BitReader::new(&[0, 2, 0xaa, 0xbb]);
        let error = read_list::<_, u16, Empty>(&mut reader).unwrap_err();
        assert!(matches!(error.kind, ErrorKind::NoProgress), "{error}");
    }

    #[test]
    fn list_is_read_up_to_its_byte_length_and_no_further() {
        let mut reader = BitReader::new(&[0, 4, 0, 1, 0, 2, 0xff]);
        assert_eq!(read_list::<_, u16, u16>(&mut reader).unwrap(), [1, 2]);
        assert_eq!(reader.read::<u8>().unwrap(), 0xff);
    }

    #[test]
    fn uint24_length_is_three_big_endian_bytes() {
        let mut written = BitWriter::new();
        write_list::<_, u24, _>(&[0x0102_u16, 0x0304], &mut written).unwrap();
        let wire = written.into_bytes();
        assert_eq!(wire, [0, 0, 4, 1, 2, 3, 4]);
        let mut reader = BitReader::new(&wire);
        assert_eq!(
            read_list::<_, u24, u16>(&mut reader).unwrap(),
            [0x0102, 0x0304]
        );
    }

    #[test]
    fn list_too_long_for_its_prefix_is_refused_not_truncated() {
        let items = vec![0_u16; 0x8000];
        assert!(write_list::<_, u16, _>(&items, &mut BitWriter::new()).is_err());
    }
}
