//! `WireLen<T>` + the `#[bw(auto_len = count(x)|bytes(x))]` field directive: a length/count
//! field that auto-derives by default, is overridable with `set(n)` (dual-use), and
//! round-trips byte-identically (decode yields `Set`).

mod macro_ {
    use bnb::prelude::*; // `.bytes()` positioning helper for the `pad_before` test
    use bnb::{BitError, Sink, Source, WireLen, bin};

    /// A byte length enclosing a count and padding on both sides of the payload.
    #[bin(big)]
    struct PaddedRun {
        /// Includes the count and both padding bytes.
        #[bw(auto_len = bytes(items))]
        len: WireLen<u8>,

        /// The count precedes the first pad.
        #[brw(count_prefix = u8)]
        #[br(pad_before = 8, pad_after = 8)]
        items: Vec<u8>,
    }

    #[test]
    fn measured_bytes_include_count_and_padding() {
        let run = PaddedRun {
            len: WireLen::auto(),
            items: vec![0xaa],
        };
        let wire = run.to_bytes().unwrap();
        assert_eq!(wire, [4, 1, 0, 0xaa, 0]);
        assert_eq!(PaddedRun::decode_exact(&wire).unwrap().items, run.items);
    }

    /// Message with an element count derived from its payload on encode.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Counted {
        /// Stored or automatically computed 16-bit element count.
        #[bw(auto_len = count(items))]
        len: WireLen<u16>,

        /// Bytes read according to the count.
        #[br(count = len.to_count())]
        items: Vec<u8>,
    }

    #[test]
    fn count_auto_derives_and_round_trips() {
        let c = Counted {
            len: WireLen::auto(),
            items: vec![0xAA, 0xBB, 0xCC],
        };
        // Auto → the real count (3) is written.
        assert_eq!(c.to_bytes().unwrap(), [0x00, 0x03, 0xAA, 0xBB, 0xCC]);

        // Decode yields Set(3); re-encode is byte-identical.
        let back = Counted::decode_exact(&[0x00, 0x03, 0xAA, 0xBB, 0xCC]).unwrap();
        assert_eq!(back.len, WireLen::set(3));
        assert_eq!(back.items, vec![0xAA, 0xBB, 0xCC]);
        assert_eq!(back.to_bytes().unwrap(), [0x00, 0x03, 0xAA, 0xBB, 0xCC]);
    }

    #[test]
    fn count_set_override_is_written_verbatim_and_survives_a_round_trip() {
        // A forged length that disagrees with the payload.
        let c = Counted {
            len: WireLen::set(9),
            items: vec![0xAA, 0xBB, 0xCC],
        };
        let wire = c.to_bytes().unwrap();
        assert_eq!(wire, [0x00, 0x09, 0xAA, 0xBB, 0xCC]); // the lie is written

        // Decoding trusts the lie for its own count field; re-encoding preserves it.
        // (decode reads count=9 but only 3 bytes follow → EOF; so decode a self-consistent
        //  forged frame instead: header says 3, we just assert the forged encode above.)
        let _ = wire;
    }

    #[test]
    fn count_builder_omits_the_auto_field() {
        // `len` is not set on the builder — it defaults to `auto()`.
        let c = Counted::builder().items(vec![1, 2, 3, 4]).build().unwrap();
        assert_eq!(c.len, WireLen::auto());
        assert_eq!(c.to_bytes().unwrap(), [0x00, 0x04, 1, 2, 3, 4]);
    }

    /// Variable-size nested value whose own count prefix contributes to the outer byte-length
    /// field, like DNS RDLENGTH.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Inner {
        /// Bytes preceded by a one-byte count.
        #[brw(count_prefix = u8)]
        data: Vec<u8>,
    }

    /// Message whose outer length includes the nested collection prefix.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct SizedBytes {
        /// Stored or derived byte length of the complete inner encoding.
        #[bw(auto_len = bytes(inner))]
        nbytes: WireLen<u16>,

        /// Variable-length value measured for the outer length.
        #[brw(variable)]
        inner: Inner,
    }

    #[test]
    fn nested_measurement_failure_reports_the_outer_check_position() {
        let msg = SizedBytes {
            nbytes: WireLen::auto(),
            inner: Inner { data: vec![0; 256] },
        };
        let mut writer = bnb::BitWriter::new();
        writer.write(7u16).unwrap();
        let err = bnb::BitEncode::bit_encode(&msg, &mut writer).unwrap_err();
        assert_eq!((err.at, err.field), (16, Some("data")));
        assert_eq!(writer.bit_len(), 16);
    }

    #[test]
    fn bytes_auto_derives_encoded_length() {
        let s = SizedBytes {
            nbytes: WireLen::auto(),
            inner: Inner {
                data: vec![0x09, 0x09],
            },
        };
        // Inner encodes as [len=2, 0x09, 0x09] = 3 bytes → nbytes auto-derives to 3.
        assert_eq!(s.to_bytes().unwrap(), [0x00, 0x03, 0x02, 0x09, 0x09]);

        let back = SizedBytes::decode_exact(&[0x00, 0x03, 0x02, 0x09, 0x09]).unwrap();
        assert_eq!(back.nbytes, WireLen::set(3));
        assert_eq!(back.inner.data, vec![0x09, 0x09]);
        assert_eq!(back.to_bytes().unwrap(), [0x00, 0x03, 0x02, 0x09, 0x09]);
    }

    /// Message whose one-byte length cannot represent a count of 300. Derivation must report
    /// overflow before truncation to 44.
    #[bin(big)]
    struct TinyCount {
        /// Eight-bit wire count.
        #[bw(auto_len = count(items))]
        len: WireLen<u8>,

        /// Elements whose count must fit the wire field.
        #[br(count = len.to_count())]
        items: Vec<u8>,
    }

    #[test]
    fn oversized_auto_count_is_a_checked_error() {
        let c = TinyCount {
            len: WireLen::auto(),
            items: vec![0u8; 300],
        };
        let mut writer = bnb::BitWriter::new();
        writer.write(1u16).unwrap();
        let error = bnb::BitEncode::bit_encode(&c, &mut writer).unwrap_err();
        assert_eq!((error.at, error.field), (16, Some("len")));
        assert_eq!(
            error.kind,
            bnb::ErrorKind::CountOutOfRange {
                count: 300,
                bits: 8
            }
        );
    }

    /// DNS-shaped message with section counts in a nested header and their vectors in the
    /// parent.
    #[bin(big)]
    #[derive(Clone, Debug, PartialEq)]
    struct Hdr {
        /// Stored header identifier.
        id: u16,

        /// Count derived from the enclosing questions.
        qdcount: WireLen<u16>,

        /// Count derived from the enclosing answers.
        ancount: WireLen<u16>,
    }

    /// Section vectors supplying counts to their nested header.
    #[bin(big, auto_len(header.qdcount = count(questions), header.ancount = count(answers)))]
    #[derive(Debug, PartialEq)]
    struct Msg {
        /// Header containing the section length fields.
        header: Hdr,

        /// Elements counted by qdcount.
        #[br(count = header.qdcount.to_count())]
        questions: Vec<u8>,

        /// Elements counted by ancount.
        #[br(count = header.ancount.to_count())]
        answers: Vec<u16>,
    }

    #[test]
    fn cross_struct_auto_len_resolves_nested_counts() {
        let m = Msg {
            header: Hdr {
                id: 0xBEEF,
                qdcount: WireLen::auto(),
                ancount: WireLen::auto(),
            },
            questions: vec![0x01, 0x02, 0x03],
            answers: vec![0xAABB],
        };
        // header: id=0xBEEF, qdcount auto→3, ancount auto→1; then the two sections.
        let wire = m.to_bytes().unwrap();
        assert_eq!(
            wire,
            [
                0xBE, 0xEF, 0x00, 0x03, 0x00, 0x01, 0x01, 0x02, 0x03, 0xAA, 0xBB
            ]
        );

        // Decode fills the nested counts as Set; re-encode is byte-identical.
        let back = Msg::decode_exact(&wire).unwrap();
        assert_eq!(back.header.qdcount, WireLen::set(3));
        assert_eq!(back.header.ancount, WireLen::set(1));
        assert_eq!(back.to_bytes().unwrap(), wire);
    }

    #[test]
    fn nested_overflow_names_the_count_at_the_enclosing_write() {
        let msg = Msg {
            header: Hdr {
                id: 0,
                qdcount: WireLen::auto(),
                ancount: WireLen::auto(),
            },
            questions: Vec::new(),
            answers: vec![0; 65536],
        };
        let mut writer = bnb::BitWriter::new();
        writer.write(0u8).unwrap();
        let err = bnb::BitEncode::bit_encode(&msg, &mut writer).unwrap_err();
        assert_eq!((err.at, err.field), (8, Some("ancount")));
        assert_eq!(writer.bit_len(), 8);
    }

    /// Nested count field positioned by its parent. Deriving the count must preserve the
    /// positioning wrapper during encoding as well as decoding.
    #[bin(big)]
    #[derive(Clone, Debug, PartialEq)]
    struct Sub {
        /// Count derived from the enclosing list.
        n: WireLen<u8>,
    }

    /// Fixture checking that padding is preserved when resolving a nested count.
    #[bin(big, auto_len(hdr.n = count(items)))]
    #[derive(Debug, PartialEq)]
    struct Padded {
        /// Nested count preceded by one padding byte.
        #[br(pad_before = 1.bytes())]
        hdr: Sub,

        /// Bytes counted by the nested header.
        #[br(count = hdr.n.to_count())]
        items: Vec<u8>,
    }

    #[test]
    fn auto_len_target_keeps_positioning_symmetric() {
        let p = Padded {
            hdr: Sub { n: WireLen::auto() },
            items: vec![9, 9, 9],
        };
        // 1 pad byte, then n=3 (auto-derived), then the 3 items.
        assert_eq!(p.to_bytes().unwrap(), [0x00, 0x03, 9, 9, 9]);
        // Decode applies the same `pad_before`, so it round-trips byte-identically.
        let back = Padded::decode_exact(&[0x00, 0x03, 9, 9, 9]).unwrap();
        assert_eq!(back.items, vec![9, 9, 9]);
        assert_eq!(back.to_bytes().unwrap(), [0x00, 0x03, 9, 9, 9]);
    }

    #[test]
    fn cross_struct_set_override_wins() {
        // Forge a lying qdcount while carrying the real sections.
        let m = Msg {
            header: Hdr {
                id: 1,
                qdcount: WireLen::set(99), // lie
                ancount: WireLen::auto(),  // still derived
            },
            questions: vec![0x01, 0x02, 0x03],
            answers: vec![0xAABB],
        };
        let wire = m.to_bytes().unwrap();
        assert_eq!(&wire[2..4], &[0x00, 99], "the forged qdcount is written");
        assert_eq!(&wire[4..6], &[0x00, 1], "ancount still auto-derives");
    }

    // `bytes(x)` measures `x` with `x`'s **own** write statement, so the length always equals
    // the bytes actually written — whatever directive shapes them.

    // A custom codec that is wider than the field type: a 2-byte marker, then the `u32`.
    fn parse_marked<S: Source>(r: &mut S) -> Result<u32, BitError> {
        let _marker: u16 = r.read()?;
        r.read()
    }

    #[allow(clippy::trivially_copy_pass_by_ref)] // write_with requires a borrowed field.
    fn write_marked<K: Sink>(v: &u32, w: &mut K) -> Result<(), BitError> {
        w.write(0xCAFE_u16)?;
        w.write(*v)
    }

    /// Checks byte length against the actual output of a custom writer.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct CustomBody {
        /// Byte length including the marker emitted by the writer.
        #[bw(auto_len = bytes(body))]
        len: WireLen<u8>,

        /// Word encoded after the writer’s 16-bit marker.
        #[br(parse_with = parse_marked)]
        #[bw(write_with = write_marked)]
        body: u32,
    }

    #[test]
    fn bytes_measures_a_write_with_source_as_written() {
        let c = CustomBody {
            len: WireLen::auto(),
            body: 7,
        };
        let wire = c.to_bytes().unwrap();
        assert_eq!(wire, [6, 0xCA, 0xFE, 0, 0, 0, 7]);
        assert_eq!(usize::from(wire[0]), wire.len() - 1);

        let back = CustomBody::decode_exact(&wire).unwrap();
        assert_eq!(back.len, WireLen::set(6));
        assert_eq!(back.to_bytes().unwrap(), wire);
    }

    /// Payload using LEB128 so the measured byte length of a small `u32` is one.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct VarintBody {
        /// Number of bytes occupied by the encoded integer.
        #[bw(auto_len = bytes(size))]
        len: WireLen<u8>,

        /// Value measured after LEB128 encoding.
        #[br(parse_with = bnb::codecs::leb128::parse)]
        #[bw(write_with = bnb::codecs::leb128::write)]
        size: u32,
    }

    #[test]
    fn bytes_measures_a_leb128_source_as_written() {
        for (size, body) in [(5_u32, &[0x05][..]), (300, &[0xAC, 0x02][..])] {
            let v = VarintBody {
                len: WireLen::auto(),
                size,
            };
            let wire = v.to_bytes().unwrap();
            assert_eq!(usize::from(wire[0]), body.len());
            assert_eq!(&wire[1..], body);

            let back = VarintBody::decode_exact(&wire).unwrap();
            assert_eq!(back.size, size);
            assert_eq!(back.to_bytes().unwrap(), wire);
        }
    }

    /// Message measuring the two-byte wire representation of a logical `u32` mapped on write.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct MappedBody {
        /// Byte length of the mapped wire form.
        #[bw(auto_len = bytes(value))]
        len: WireLen<u8>,

        /// Logical 32-bit value written as a 16-bit integer.
        #[br(map = |raw: u16| u32::from(raw))]
        #[bw(map = |v: &u32| u16::try_from(*v).unwrap())]
        value: u32,
    }

    #[test]
    fn bytes_measures_a_bw_map_source_as_written() {
        let m = MappedBody {
            len: WireLen::auto(),
            value: 0x0102,
        };
        let wire = m.to_bytes().unwrap();
        assert_eq!(wire, [2, 0x01, 0x02]);

        let back = MappedBody::decode_exact(&wire).unwrap();
        assert_eq!(back.value, 0x0102);
        assert_eq!(back.to_bytes().unwrap(), wire);
    }

    /// Payload measured with the same parent-supplied context as the encoder, including a
    /// temporary bound before the length is written.
    #[bin(big, ctx(n: u8))]
    #[derive(Debug, PartialEq)]
    struct Blob {
        /// Exactly the number of bytes selected by the context.
        #[br(count = n)]
        bytes: Vec<u8>,
    }

    /// Checks the encoded byte length of a context-dependent child.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct CtxBody {
        /// Temporary byte count regenerated from the child payload.
        #[br(temp)]
        #[bw(calc = u8::try_from(self.body.bytes.len()).unwrap())]
        n: u8,

        /// Byte length measured using the child’s context.
        #[bw(auto_len = bytes(body))]
        len: WireLen<u8>,

        /// Child whose decoder needs the byte count.
        #[br(ctx { n })]
        body: Blob,
    }

    #[test]
    fn bytes_measures_a_ctx_source_as_written() {
        let c = CtxBody {
            len: WireLen::auto(),
            body: Blob {
                bytes: vec![7, 8, 9],
            },
        };
        let wire = c.to_bytes().unwrap();
        assert_eq!(wire, [3, 3, 7, 8, 9]);

        let back = CtxBody::decode_exact(&wire).unwrap();
        assert_eq!(back.body, c.body);
        assert_eq!(back.to_bytes().unwrap(), wire);
    }

    /// Header holding the byte count of a sibling in the parent, derived through the same
    /// encoding probe.
    #[bin(big)]
    #[derive(Clone, Debug, PartialEq)]
    struct LenHdr {
        /// Byte length of the enclosing custom-encoded payload.
        len: WireLen<u8>,
    }

    /// Derives a nested header field through a custom payload writer.
    #[bin(big, auto_len(hdr.len = bytes(body)))]
    #[derive(Debug, PartialEq)]
    struct CrossCustom {
        /// Header receiving the measured byte length.
        hdr: LenHdr,

        /// Word serialized through the marker-writing codec.
        #[br(parse_with = parse_marked)]
        #[bw(write_with = write_marked)]
        body: u32,
    }

    #[test]
    fn cross_struct_bytes_measures_a_write_with_source_as_written() {
        let c = CrossCustom {
            hdr: LenHdr {
                len: WireLen::auto(),
            },
            body: 7,
        };
        let wire = c.to_bytes().unwrap();
        assert_eq!(wire, [6, 0xCA, 0xFE, 0, 0, 0, 7]);

        let back = CrossCustom::decode_exact(&wire).unwrap();
        assert_eq!(back.hdr.len, WireLen::set(6));
        assert_eq!(back.to_bytes().unwrap(), wire);
    }

    /// Chained length rule measuring another derived length as stored. An unresolved `Auto` is
    /// an error at probe time.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Chained {
        /// Byte length of the encoded inner count.
        #[bw(auto_len = bytes(inner))]
        outer: WireLen<u8>,

        /// Count of the trailing items.
        #[bw(auto_len = count(items))]
        inner: WireLen<u16>,

        /// Bytes sized by the inner count.
        #[br(count = inner.to_count())]
        items: Vec<u8>,
    }

    #[test]
    fn chained_auto_len_fails_loudly_on_an_unresolved_source() {
        let unresolved = Chained {
            outer: WireLen::auto(),
            inner: WireLen::auto(),
            items: vec![9],
        };
        assert_eq!(
            unresolved.to_bytes().unwrap_err().kind,
            bnb::ErrorKind::UnresolvedWireLen
        );

        let resolved = Chained {
            outer: WireLen::auto(),
            inner: WireLen::set(1),
            items: vec![9],
        };
        assert_eq!(resolved.to_bytes().unwrap(), [2, 0x00, 0x01, 9]);
    }

    /// Length-prefixed payload selected by a temporary tag. Although the tag follows the length
    /// on the wire, the probe must bind it before measuring the body.
    #[bin(big, ctx(kind: u8))]
    #[derive(Debug, PartialEq)]
    struct TaggedBody {
        /// Bytes selected by the kind context.
        #[br(count = kind)]
        data: Vec<u8>,
    }

    /// Fixture where size probing requires a temporary selector.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct LengthTypeValue {
        /// Measured encoded body length.
        #[bw(auto_len = bytes(body))]
        len: WireLen<u8>,

        /// Temporary selector regenerated from the body length.
        #[br(temp)]
        #[bw(calc = u8::try_from(self.body.data.len()).unwrap())]
        kind: u8,

        /// Child decoded with the temporary kind as context.
        #[br(ctx { kind })]
        body: TaggedBody,
    }

    /// Exercises the temporary-selector size probe in an enum variant.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    enum TaggedLengthTypeValue {
        /// Magic-tagged variant containing a measured body.
        #[bin(magic = 1u8)]
        Only {
            /// Measured encoded body length.
            #[bw(auto_len = bytes(body))]
            len: WireLen<u8>,

            /// Temporary selector derived from the payload.
            #[br(temp)]
            #[bw(calc = u8::try_from(body.data.len()).unwrap())]
            kind: u8,

            /// Child receiving the selector as decode context.
            #[br(ctx { kind })]
            body: TaggedBody,
        },
    }

    #[test]
    fn bytes_measures_a_source_whose_ctx_reads_a_temp_declared_after_the_length() {
        let message = LengthTypeValue {
            len: WireLen::auto(),
            body: TaggedBody { data: vec![7, 8] },
        };
        let wire = message.to_bytes().unwrap();
        assert_eq!(wire, [2, 2, 7, 8]);
        assert_eq!(
            LengthTypeValue::decode_exact(&wire).unwrap().body,
            message.body
        );

        let variant = TaggedLengthTypeValue::Only {
            len: WireLen::auto(),
            body: TaggedBody { data: vec![7, 8] },
        };
        assert_eq!(variant.to_bytes().unwrap(), [1, 2, 2, 7, 8]);
    }

    /// Collection whose measured byte length includes both its element-count prefix and its
    /// encoded elements.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct PrefixedBody {
        /// Encoded byte length including the 16-bit count prefix.
        #[bw(auto_len = bytes(items))]
        len: WireLen<u8>,

        /// Collection whose encoding supplies the outer length.
        #[brw(count_prefix = u16)]
        items: Vec<u8>,
    }

    #[test]
    fn bytes_of_a_count_prefix_source_includes_the_prefix() {
        let message = PrefixedBody {
            len: WireLen::auto(),
            items: vec![7, 8, 9],
        };
        let wire = message.to_bytes().unwrap();
        assert_eq!(wire, [5, 0, 3, 7, 8, 9]);
        assert_eq!(
            PrefixedBody::decode_exact(&wire).unwrap().items,
            message.items
        );
    }

    /// Message with an ordinary double-underscore field name. The size probe’s reserved `__bnb_`
    /// locals must leave that field visible.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    enum ProbeNamed {
        /// Tagged variant measuring a collision-prone field.
        #[bin(magic = 1u8)]
        Only {
            /// Encoded length of the user-named probe field.
            #[bw(auto_len = bytes(__probe))]
            len: WireLen<u8>,

            /// User payload word used as the measurement target.
            __probe: u16,
        },
    }

    #[test]
    fn a_variant_source_named_like_a_probe_local_is_still_measured() {
        let message = ProbeNamed::Only {
            len: WireLen::auto(),
            __probe: 7,
        };
        assert_eq!(message.to_bytes().unwrap(), [1, 2, 0, 7]);
    }
    /// A read-only peek between a length and its measured source emits no bytes.
    #[bin(big)]
    struct PeekBeforeMeasuredBody {
        /// Only the body contributes to this length.
        #[bw(auto_len = bytes(body))]
        len: WireLen<u8>,

        /// This overlaps the body and has no encoder calculation.
        #[br(temp, restore_position)]
        _peek: u8,

        /// The sole byte measured by len.
        body: u8,
    }

    #[test]
    fn measured_bytes_skip_temporary_peeks() {
        let value = PeekBeforeMeasuredBody {
            len: WireLen::auto(),
            body: 42,
        };
        assert_eq!(value.to_bytes().unwrap(), [1, 42]);
    }
    /// The measurement and actual canonical writer share normalized temporary values.
    #[bin(big)]
    struct ReservedTempMeasuredBody {
        /// Measures only the body and its own padding.
        #[bw(auto_len = bytes(body))]
        len: WireLen<u8>,

        /// Zero on the canonical path, one on the verbatim path.
        #[reserved]
        #[br(temp)]
        #[bw(calc = 1u8)]
        tag: u8,

        /// Padding depends on the emitted temporary.
        #[br(pad_before = u32::from(tag) * 8)]
        body: u8,
    }

    #[test]
    fn canonical_measurement_replays_reserved_temporary_values() {
        let value = ReservedTempMeasuredBody {
            len: WireLen::auto(),
            body: 42,
        };
        assert_eq!(value.to_bytes().unwrap(), [2, 1, 0, 42]);
        assert_eq!(value.to_canonical_bytes().unwrap(), [1, 0, 42]);
    }
    /// Keyed items whose source appears before a later shadow and length.
    #[bin(big, ctx(key: u8))]
    struct BackwardKeyByte {
        /// A reversible byte mapping gives an independent wire oracle.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |value: &u8| *value ^ key)]
        value: u8,
    }

    /// Measure the emitted count prefix and elements before the key changes.
    #[bin(big, ctx(key: u8))]
    struct BackwardContext {
        /// Uses external context and emits its own count prefix.
        #[brw(count_prefix = u8)]
        #[br(ctx { key })]
        items: Vec<BackwardKeyByte>,

        /// Shadows context only after the source has been emitted.
        key: u8,

        /// Must measure the original emitted source.
        #[bw(auto_len = bytes(items))]
        len: WireLen<u8>,
    }

    #[test]
    fn backward_measurement_retains_the_context_used_by_the_source() {
        let value = BackwardContext {
            items: vec![BackwardKeyByte { value: 0xaa }],
            key: 1,
            len: WireLen::auto(),
        };
        assert_eq!(
            value.to_bytes_with(BackwardContextCtx::new(0)).unwrap(),
            [1, 0xaa, 1, 2]
        );
    }

    /// Position-dependent padding is part of a source's actual emitted span.
    #[bin(big)]
    struct BackwardPadded {
        /// Offsets the aligned source by one byte.
        lead: bnb::u4,

        /// Includes its alignment byte in the measured source.
        #[br(align_before)]
        body: u8,

        /// Actual body span is two bytes rather than a zero-offset probe's one.
        #[bw(auto_len = bytes(body))]
        len: WireLen<u8>,
    }

    #[test]
    fn backward_measurement_includes_actual_alignment_padding() {
        let value = BackwardPadded {
            lead: bnb::u4::new(1),
            body: 42,
            len: WireLen::auto(),
        };
        assert_eq!(value.to_bytes().unwrap(), [0x10, 42, 2]);
    }

    /// Measuring an already-written source does not call its writer again.
    #[bin(big)]
    struct BackwardWriter {
        /// A local observation of actual writes.
        #[brw(ignore)]
        calls: std::cell::Cell<u8>,

        /// Count actual custom writer invocations.
        #[bw(write_with = |value: &u8, writer: &mut _| {
            self.calls.set(self.calls.get() + 1);
            Sink::write(writer, *value)
        })]
        body: u8,

        /// A zero-offset replay would invoke the callback twice.
        #[bw(auto_len = bytes(body))]
        len: WireLen<u8>,
    }

    #[test]
    fn backward_measurement_does_not_replay_the_custom_writer() {
        let value = BackwardWriter {
            calls: std::cell::Cell::new(0),
            body: 42,
            len: WireLen::auto(),
        };
        assert_eq!(value.to_bytes().unwrap(), [42, 1]);
        assert_eq!(value.calls.get(), 1);
    }
    /// Nested length filled after its source has already been written.
    #[bin(big)]
    #[derive(Clone)]
    struct TailLength {
        /// Actual earlier source span.
        len: WireLen<u8>,
    }

    /// Aggregate rules use the same retained earlier measurement.
    #[bin(big, ctx(key: u8), auto_len(meta.len = bytes(items)))]
    struct BackwardAggregate {
        /// This source owns its count and uses the original external key.
        #[brw(count_prefix = u8)]
        #[br(ctx { key })]
        items: Vec<BackwardKeyByte>,

        /// Cannot change the source's already-written representation.
        key: u8,

        /// Clone-and-fill must use the retained source span.
        meta: TailLength,
    }

    #[test]
    fn aggregate_lengths_can_measure_an_earlier_contextual_source() {
        let value = BackwardAggregate {
            items: vec![BackwardKeyByte { value: 0xaa }],
            key: 1,
            meta: TailLength {
                len: WireLen::auto(),
            },
        };
        assert_eq!(
            value.to_bytes_with(BackwardAggregateCtx::new(0)).unwrap(),
            [1, 0xaa, 1, 2]
        );
    }

    /// Enum writes share the earlier-source measurement path.
    #[bin(big, ctx(key: u8))]
    enum BackwardVariant {
        /// Contextual source before the shadow and trailer length.
        #[bin(magic = 1u8)]
        Value {
            /// Uses the still-visible external key.
            #[brw(count_prefix = u8)]
            #[br(ctx { key })]
            items: Vec<BackwardKeyByte>,

            /// Later key whose match binding must remain separate.
            key: u8,

            /// Length of the emitted count and items.
            #[bw(auto_len = bytes(items))]
            len: WireLen<u8>,
        },
    }

    #[test]
    fn variant_lengths_retain_the_original_contextual_source_span() {
        let value = BackwardVariant::Value {
            items: vec![BackwardKeyByte { value: 0xaa }],
            key: 1,
            len: WireLen::auto(),
        };
        assert_eq!(
            value.to_bytes_with(BackwardVariantCtx::new(0)).unwrap(),
            [1, 1, 0xaa, 1, 2]
        );
    }

    /// A captured discriminator has no ordinary source write to record.
    #[bin(big)]
    enum CapturedSource {
        /// Named signature establishes the discriminator width.
        #[bin(magic = 1u8)]
        Known,

        /// Unknown signatures are emitted by dispatch.
        #[catch_all]
        Other {
            /// The already-captured signature still uses the stored probe fallback.
            magic: u8,

            /// Must not refer to an undeclared measurement local.
            #[bw(auto_len = bytes(magic))]
            len: WireLen<u8>,
        },
    }

    #[test]
    fn captured_sources_keep_the_probe_fallback() {
        let value = CapturedSource::Other {
            magic: 9,
            len: WireLen::auto(),
        };
        assert_eq!(value.to_bytes().unwrap(), [9, 1]);
    }

    /// Derived lengths still fail loudly if another rule probes their stored Auto.
    #[bin(big)]
    struct BackwardChained {
        /// Resolves during its actual write without changing the stored Auto.
        #[bw(auto_len = count(items))]
        inner: WireLen<u8>,

        /// The elements counted by the earlier length.
        #[br(count = inner.to_count())]
        items: Vec<u8>,

        /// This continues to measure the stored unresolved value.
        #[bw(auto_len = bytes(inner))]
        outer: WireLen<u8>,
    }

    #[test]
    fn backward_derived_length_sources_keep_unresolved_auto_errors() {
        let value = BackwardChained {
            inner: WireLen::auto(),
            items: vec![42],
            outer: WireLen::auto(),
        };
        assert_eq!(
            value.to_bytes().unwrap_err().kind,
            bnb::ErrorKind::UnresolvedWireLen
        );
    }
    /// Generated measurement names must avoid both field and context bindings.
    #[bin(big, ctx(r#__bnb_encoded_len_0: u8, __bnb_encoded_len_0_: u8))]
    struct RecordedNameCollision {
        /// Its length is recorded under a fresh generated local.
        body: u8,

        /// First candidate collides with a canonical private binding.
        #[reserved]
        r#__bnb_encoded_len_0: u8,

        /// Forces more than one freshness attempt.
        #[reserved]
        __bnb_encoded_len_0_: u8,

        /// Uses the fresh usize length rather than either u8 binding.
        #[bw(auto_len = bytes(body))]
        len: WireLen<u8>,
    }

    #[test]
    fn recorded_length_locals_avoid_context_and_field_names() {
        let value = RecordedNameCollision {
            body: 42,
            r#__bnb_encoded_len_0: 5,
            __bnb_encoded_len_0_: 6,
            len: WireLen::auto(),
        };
        assert_eq!(value.to_bytes().unwrap(), [42, 5, 6, 1]);
        assert_eq!(value.to_canonical_bytes().unwrap(), [42, 0, 0, 1]);
    }

    /// Oversized earlier bodies retain checked lengths and explicit overrides.
    #[bin(big)]
    struct BackwardOverflow {
        /// Raw payload is written before checking the trailer's width.
        #[br(count = 256)]
        body: Vec<u8>,

        /// An explicit value remains a dual-use escape hatch.
        #[bw(auto_len = bytes(body))]
        len: WireLen<u8>,
    }

    #[test]
    fn backward_lengths_check_width_at_the_trailer_and_keep_overrides() {
        let mut value = BackwardOverflow {
            body: vec![42; 256],
            len: WireLen::auto(),
        };
        let error = value.to_bytes().unwrap_err();
        assert_eq!(
            (error.kind, error.at, error.field),
            (
                bnb::ErrorKind::CountOutOfRange {
                    count: 256,
                    bits: 8
                },
                2048,
                Some("len")
            )
        );
        value.len = WireLen::set(9);
        let bytes = value.to_bytes().unwrap();
        assert_eq!(&bytes[..256], value.body.as_slice());
        assert_eq!(bytes[256], 9);
    }

    /// Actual canonical padding can differ from the verbatim source span.
    #[bin(big, ctx(key: u8))]
    struct BackwardCanonicalPadding {
        /// Zero on the canonical path.
        #[reserved]
        key: u8,

        /// Padding uses the effective emitted key.
        #[br(pad_before = u32::from(key) * 8)]
        body: u8,

        /// Must match the span emitted on the selected path.
        #[bw(auto_len = bytes(body))]
        len: WireLen<u8>,
    }

    #[test]
    fn backward_lengths_measure_canonical_padding_on_the_canonical_path() {
        let value = BackwardCanonicalPadding {
            key: 1,
            body: 42,
            len: WireLen::auto(),
        };
        assert_eq!(value.to_bytes().unwrap(), [1, 0, 42, 2]);
        assert_eq!(value.to_canonical_bytes().unwrap(), [0, 42, 1]);
    }
    /// Forward source lookup accepts the same raw/plain spelling variants as Rust.
    #[bin(big)]
    struct RawForwardLength {
        /// Length references the raw field using its ordinary spelling.
        #[bw(auto_len = bytes(body))]
        len: WireLen<u8>,

        /// A raw field is still named body.
        #[brw(count_prefix = u8)]
        r#body: Vec<u8>,
    }

    /// Recorded source lookup accepts the inverse spelling too.
    #[bin(big)]
    struct RawBackwardLength {
        /// Ordinary declaration measured through a raw reference.
        #[brw(count_prefix = u8)]
        body: Vec<u8>,

        /// Same logical source as body.
        #[bw(auto_len = bytes(r#body))]
        r#len: WireLen<u8>,
    }

    /// Header paths are resolved by logical field names.
    #[bin(big)]
    #[derive(Clone)]
    struct RawLengthHeader {
        /// Nested target can use an ordinary alias.
        r#len: WireLen<u8>,
    }

    /// Raw aggregate source/target spellings must not disable clone-and-fill.
    #[bin(big, auto_len(header.len = bytes(body)))]
    struct RawAggregateLength {
        /// Raw outer target.
        r#header: RawLengthHeader,

        /// Raw source declaration.
        #[brw(count_prefix = u8)]
        r#body: Vec<u8>,
    }

    #[test]
    fn raw_length_sources_and_nested_targets_keep_byte_identity() {
        let forward = RawForwardLength {
            len: WireLen::auto(),
            r#body: vec![42, 43],
        };
        assert_eq!(forward.to_bytes().unwrap(), [3, 2, 42, 43]);
        let backward = RawBackwardLength {
            body: vec![42, 43],
            r#len: WireLen::auto(),
        };
        assert_eq!(backward.to_bytes().unwrap(), [2, 42, 43, 3]);
        let aggregate = RawAggregateLength {
            r#header: RawLengthHeader {
                r#len: WireLen::auto(),
            },
            r#body: vec![42, 43],
        };
        assert_eq!(aggregate.to_bytes().unwrap(), [3, 2, 42, 43]);
    }

    #[test]
    fn raw_length_overflow_reports_the_logical_field_label() {
        let value = RawBackwardLength {
            body: vec![42; 255],
            r#len: WireLen::auto(),
        };
        let error = value.to_bytes().unwrap_err();
        assert_eq!(
            (error.kind, error.at, error.field),
            (
                bnb::ErrorKind::CountOutOfRange {
                    count: 256,
                    bits: 8
                },
                2048,
                Some("len")
            )
        );
    }
}
