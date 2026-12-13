//! `#[brw(count_prefix = <Ty>)]` — the length-prefixed count sugar (ROADMAP: findings
//! from the examples review, item 1). The count and payload are one field.
//! The prefix sizes the `Vec` on read and is recomputed from `len()` on write — derived,
//! never stored, can never drift. Encode is **checked**: an oversized collection is a
//! `BitError`, never a silently wrapped prefix.

mod macro_ {
    /// An empty wire value remains useful alone, but cannot be a counted element.
    #[bnb::bin(big)]
    #[derive(Debug)]
    struct ZeroWidth {}

    /// The item count cannot distinguish any bytes for a zero-width element.
    #[bnb::bin(big)]
    #[derive(Debug)]
    struct ZeroWidthList {
        /// Encoded elements must make progress just as their decoders must.
        #[brw(count_prefix = u8)]
        values: Vec<ZeroWidth>,
    }

    #[test]
    fn counted_elements_must_make_progress_on_encode_and_decode() {
        let empty = ZeroWidthList { values: vec![] };
        assert_eq!(empty.to_bytes().unwrap(), [0]);
        let populated = ZeroWidthList {
            values: vec![ZeroWidth {}],
        };
        let error = populated.to_bytes().unwrap_err();
        assert_eq!(error.kind, bnb::ErrorKind::NoProgress);
        assert_eq!(error.at, 8);
        assert_eq!(error.field, Some("values"));
        let error = ZeroWidthList::decode_exact(&[1]).unwrap_err();
        assert_eq!(error.kind, bnb::ErrorKind::NoProgress);
    }

    /// A context-dependent value may also occupy no bytes.
    #[bnb::bin(big, ctx(tag: u8))]
    #[derive(Debug)]
    struct ContextWidth {
        /// The external tag is used only when decoding.
        #[br(count = tag)]
        values: Vec<u8>,
    }

    /// Context-driven elements use a separate generated loop.
    #[bnb::bin(big)]
    #[derive(Debug)]
    struct ContextWidthList {
        /// Zero tells each child to decode an empty vector.
        tag: u8,

        /// Both codec directions must reject the empty child.
        #[brw(count_prefix = u8)]
        #[br(ctx { tag })]
        values: Vec<ContextWidth>,
    }

    #[test]
    fn contextual_counted_elements_must_make_progress() {
        let message = ContextWidthList {
            tag: 0,
            values: vec![ContextWidth { values: vec![] }],
        };
        let error = message.to_bytes().unwrap_err();
        assert_eq!(error.kind, bnb::ErrorKind::NoProgress);
        assert_eq!(error.at, 16);
        assert_eq!(error.field, Some("values"));
        let error = ContextWidthList::decode_exact(&[0, 1]).unwrap_err();
        assert_eq!(error.kind, bnb::ErrorKind::NoProgress);
    }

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

    /// The same wire shape, hand-written with a separate count.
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

    /// Positioning for an ordinary counted field applies to its elements.
    #[bin(big)]
    struct PaddedCount {
        /// A nibble count, alignment and an extra byte before the first item.
        #[br(align_before, pad_before = 8)]
        #[brw(count_prefix = u4)]
        items: Vec<u8>,
    }

    #[test]
    fn an_ordinary_count_precedes_element_alignment_and_padding() {
        let message = PaddedCount { items: vec![42] };
        assert_eq!(message.to_bytes().unwrap(), [0x10, 0, 42]);
        assert_eq!(
            PaddedCount::decode_exact(&[0x10, 0, 42]).unwrap().items,
            [42]
        );
    }

    /// A seek applies to the elements after reading the count in place.
    #[bin(big, read_only)]
    struct RemoteBody {
        /// Bytes at absolute bit 16.
        #[br(seek = 16)]
        #[brw(count_prefix = u8)]
        items: Vec<u8>,
    }

    #[test]
    fn an_ordinary_count_precedes_the_element_seek() {
        assert_eq!(RemoteBody::decode_exact(&[1, 0, 42]).unwrap().items, [42]);
    }

    /// A peek overlaps the complete following word, including its first byte.
    #[bin(big)]
    struct PeekedWord {
        /// A counted view of the word.
        #[br(restore_position)]
        #[brw(count_prefix = u8)]
        view: Vec<u8>,

        /// The field that owns the bytes.
        word: u16,
    }

    #[test]
    fn peek_rewinds_the_count_and_omits_it_on_write() {
        let peek = PeekedWord::decode_exact(&[1, 42]).unwrap();
        assert_eq!(peek.view, [42]);
        assert_eq!(peek.word, 0x012a);
        assert_eq!(peek.to_bytes().unwrap(), [1, 42]);
    }

    /// A nested count whose write would spill out of the enclosing list.
    #[bin(big)]
    struct Full {
        /// Fill the entire one-byte length budget.
        header: [u8; 255],

        /// Even an empty payload needs its count.
        #[brw(count_prefix = u8)]
        payload: Vec<u8>,
    }

    #[test]
    fn a_rejected_count_write_names_the_collection() {
        let item = Full {
            header: [0; 255],
            payload: vec![],
        };
        let mut w = bnb::BitWriter::new();
        let err = bnb::codecs::prefixed::write_list::<_, u8, _>(&[item], &mut w).unwrap_err();
        assert_eq!((err.at, err.field), (0, Some("payload")));
        assert_eq!(w.bit_len(), 0);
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
}
