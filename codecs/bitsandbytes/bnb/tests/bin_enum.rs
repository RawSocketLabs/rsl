//! `#[bin]` on an enum — tagged-union dispatch.
//!
//! Two orthogonal concepts: `magic` is a wire constant (byte string or byte-aligned int)
//! that is read *and* written — the discriminant under magic dispatch, or a verified
//! signature on a tag-variant; `tag` is a read-only selector from `ctx` that picks the
//! variant and is never on the wire. `#[catch_all]` preserves an unknown discriminant
//! (dual-use); without one a magic enum is a closed set (unknown ⇒ decode error).

mod macro_ {

    use bnb::{ErrorKind, bin};

    /// Context dispatch with a seekable fallback that probes different lengths.
    #[bin(big, ctx(sel: u8), tag = sel)]
    #[derive(Debug, PartialEq)]
    enum HybridProbe {
        /// Context wins over matching bytes.
        #[bin(tag = 1)]
        Tagged(u8),

        /// Short prefix.
        #[bin(magic = b"A")]
        Short(u8),

        /// Longer prefix.
        #[bin(magic = b"CDE")]
        Long,
    }

    #[test]
    fn context_dispatch_can_probe_mixed_width_signatures() {
        let decode =
            |bytes: &[u8], sel| HybridProbe::decode_with_exact(bytes, HybridProbeCtx { sel });
        assert_eq!(decode(b"A", 1).unwrap(), HybridProbe::Tagged(b'A'));
        assert_eq!(decode(b"A2", 2).unwrap(), HybridProbe::Short(b'2'));
        assert_eq!(decode(b"CDE", 2).unwrap(), HybridProbe::Long);
        let mut reader = bnb::BitReader::new(b"XYZ");
        let err = <HybridProbe as bnb::DecodeWith<_>>::decode_with(
            &mut reader,
            HybridProbeCtx { sel: 2 },
        )
        .unwrap_err();
        assert!(err.dispatch_error_for::<HybridProbe>().is_some());
        assert_eq!(reader.bit_pos(), 0);
    }

    /// The same probe nested as a single value and a counted sequence.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct ProbeEnvelope {
        /// Selector shared by the children.
        sel: u8,

        /// A single dispatched value.
        #[br(ctx { sel })]
        first: HybridProbe,

        /// Counted children use the same context.
        #[br(count = 1, ctx { sel })]
        rest: Vec<HybridProbe>,
    }

    #[test]
    fn nested_probe_uses_the_context_trait() {
        let packet = ProbeEnvelope::decode_exact(b"\x02CDEA1").unwrap();
        assert_eq!(packet.first, HybridProbe::Long);
        assert_eq!(packet.rest, [HybridProbe::Short(b'1')]);
    }

    /// Nested word used as a variant payload.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Inner {
        /// Big-endian payload word.
        x: u16,
    }

    /// Payload shapes selected by a 16-bit magic discriminator, covering each supported variant
    /// form.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    enum Rdata {
        /// Tuple newtype holding the 32-bit payload after discriminator 1.
        #[bin(magic = 1u16)]
        A(u32),

        /// Two separately stored port bytes after discriminator 2.
        #[bin(magic = 2u16)]
        Port {
            /// First stored port byte.
            lo: u8,

            /// Second stored port byte.
            hi: u8,
        }, // struct variant

        /// Nested message containing the word after discriminator 3.
        #[bin(magic = 3u16)]
        Nested(#[nested] Inner),

        /// Discriminator zero without a payload.
        #[bin(magic = 0u16)]
        Ping,

        /// Unregistered discriminator followed by two raw bytes.
        #[catch_all]
        Other {
            /// Original unmatched sixteen-bit discriminator.
            magic: u16,

            /// Two payload bytes following the discriminator.
            #[br(count = 2)]
            raw: Vec<u8>,
        },
    }

    #[test]
    fn int_magic_roundtrips_every_variant_shape() {
        let cases: &[(Rdata, &[u8])] = &[
            (Rdata::A(0xDEAD_BEEF), &[0x00, 0x01, 0xDE, 0xAD, 0xBE, 0xEF]),
            (
                Rdata::Port { lo: 0x11, hi: 0x22 },
                &[0x00, 0x02, 0x11, 0x22],
            ),
            (
                Rdata::Nested(Inner { x: 0xBEEF }),
                &[0x00, 0x03, 0xBE, 0xEF],
            ),
            (Rdata::Ping, &[0x00, 0x00]),
        ];
        for (val, bytes) in cases {
            assert_eq!(&val.to_bytes().unwrap(), bytes, "encode {val:?}");
            assert_eq!(
                &Rdata::decode_exact(bytes).unwrap(),
                val,
                "decode {bytes:?}"
            );
        }
    }

    #[test]
    fn catch_all_captures_an_unknown_magic_and_roundtrips() {
        let bytes = [0x00, 0x09, 0xAA, 0xBB]; // magic 9 matches nothing
        let decoded = Rdata::decode_exact(&bytes).unwrap();
        assert_eq!(
            decoded,
            Rdata::Other {
                magic: 9,
                raw: vec![0xAA, 0xBB],
            }
        );
        assert_eq!(decoded.to_bytes().unwrap(), bytes); // unknown magic preserved
    }

    #[test]
    fn magic_accessor_reports_each_variants_signature() {
        assert_eq!(Rdata::A(5).magic(), 1);
        assert_eq!(Rdata::Ping.magic(), 0);
        assert_eq!(
            Rdata::Other {
                magic: 99,
                raw: vec![]
            }
            .magic(),
            99
        );
    }

    /// Chunk selected by a four-byte signature.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    enum Chunk {
        /// Dimensions after the IHDR signature.
        #[bin(magic = b"IHDR")]
        Header {
            /// Width carried in the first header word.
            width: u16,

            /// Height carried in the second header word.
            height: u16,
        },

        /// One data byte after the IDAT signature.
        #[bin(magic = b"IDAT")]
        Data(u8),

        /// Unregistered four-byte signature and its payload.
        #[catch_all]
        Other {
            /// Original four-byte signature.
            magic: [u8; 4],

            /// Single payload byte after the signature.
            #[br(count = 1)]
            rest: Vec<u8>,
        },
    }

    #[test]
    fn byte_string_magic_dispatch() {
        let hdr = [b'I', b'H', b'D', b'R', 0x00, 0x10, 0x00, 0x20];
        assert_eq!(
            Chunk::decode_exact(&hdr).unwrap(),
            Chunk::Header {
                width: 16,
                height: 32
            }
        );
        assert_eq!(
            Chunk::Header {
                width: 16,
                height: 32
            }
            .to_bytes()
            .unwrap(),
            hdr
        );
        assert_eq!(
            Chunk::Header {
                width: 0,
                height: 0
            }
            .magic(),
            *b"IHDR"
        );

        let unknown = [b'X', b'X', b'X', b'X', 0x42];
        assert_eq!(
            Chunk::decode_exact(&unknown).unwrap(),
            Chunk::Other {
                magic: *b"XXXX",
                rest: vec![0x42],
            }
        );
        assert_eq!(
            Chunk::decode_exact(&unknown).unwrap().to_bytes().unwrap(),
            unknown
        );
    }

    /// Closed set of one-byte discriminators. Decoding an unknown magic value fails.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    enum Closed {
        /// One payload byte tagged with 1.
        #[bin(magic = 1u8)]
        One(u8),

        /// One payload byte tagged with 2.
        #[bin(magic = 2u8)]
        Two(u8),
    }

    #[test]
    fn closed_magic_set_errors_on_unknown() {
        assert_eq!(Closed::decode_exact(&[1, 0x42]).unwrap(), Closed::One(0x42));
        assert_eq!(Closed::decode_exact(&[2, 0x99]).unwrap(), Closed::Two(0x99));
        assert!(Closed::decode_exact(&[9, 0x00]).is_err());
    }

    /// Union that reads or writes its shared BNB prefix once before dispatching to a variant.
    #[bin(big, magic = b"BNB")]
    #[derive(Debug, PartialEq)]
    enum Pre {
        /// Sixteen-bit value after the shared prefix and tag 1.
        #[bin(magic = 1u8)]
        A(u16),

        /// Empty payload after the shared prefix and tag 2.
        #[bin(magic = 2u8)]
        B,
    }

    #[test]
    fn enum_level_magic_prefix() {
        let a = [b'B', b'N', b'B', 0x01, 0xCA, 0xFE];
        assert_eq!(Pre::decode_exact(&a).unwrap(), Pre::A(0xCAFE));
        assert_eq!(Pre::A(0xCAFE).to_bytes().unwrap(), a);
        // A wrong prefix is rejected before dispatch.
        assert!(Pre::decode_exact(&[b'X', b'N', b'B', 0x01, 0x00, 0x00]).is_err());
    }

    /// Body selected by a caller-supplied tag that consumes no wire bytes.
    #[bin(big, ctx(kind: u16), tag = kind)]
    #[derive(Debug, PartialEq)]
    enum Body {
        /// Four-byte value selected by context tag 1.
        #[bin(tag = 1)]
        Login(u32),

        /// Single data byte selected by context tag 2.
        #[bin(tag = 2)]
        Data {
            /// Data byte following the externally supplied selection.
            n: u8,
        },
    }

    /// Frame storing the selector alongside its body.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Packet {
        /// Stored selector forwarded to the body decoder.
        kind: u16,

        /// Payload interpreted with the stored selector.
        #[br(ctx { kind })]
        body: Body,
    }

    #[test]
    fn tag_dispatch_writes_no_discriminant() {
        let p = Packet {
            kind: 1,
            body: Body::Login(0xAABB_CCDD),
        };
        let bytes = [0x00, 0x01, 0xAA, 0xBB, 0xCC, 0xDD]; // kind, then payload only
        assert_eq!(p.to_bytes().unwrap(), bytes);
        assert_eq!(Packet::decode_exact(&bytes).unwrap(), p);

        // Standalone: the enum reads no tag, only the payload (one byte here).
        let b = Body::decode_with_exact(&[0x07], BodyCtx { kind: 2 }).unwrap();
        assert_eq!(b, Body::Data { n: 7 });
        assert_eq!(b.tag(), 2);
    }

    /// Frame storing the body and recomputing its temporary wire selector from `body.tag()`
    /// during encoding.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    struct Packet2 {
        /// Wire-only selector computed from the variant on write.
        #[br(temp)]
        #[bw(calc = self.body.tag())]
        kind: u16,

        /// Stored payload that determines the outgoing selector.
        #[br(ctx { kind })]
        body: Body,
    }

    #[test]
    fn temp_tag_recomputed_on_encode_and_passed_as_ctx() {
        let p = Packet2 {
            body: Body::Data { n: 7 },
        };
        assert_eq!(p.to_bytes().unwrap(), [0x00, 0x02, 0x07]);
        assert_eq!(Packet2::decode_exact(&[0x00, 0x02, 0x07]).unwrap(), p);
    }

    // ── `decode_as_<variant>` parses the bytes as one explicit variant (bypassing
    //    dispatch); `decode_tagged` feeds a tag enum its selector. ──
    #[test]
    fn decode_as_explicit_variant_magic() {
        assert_eq!(
            Rdata::decode_as_a(&[0x00, 0x01, 0xDE, 0xAD, 0xBE, 0xEF]).unwrap(),
            Rdata::A(0xDEAD_BEEF)
        );
        assert_eq!(
            Rdata::decode_as_port(&[0x00, 0x02, 0x11, 0x22]).unwrap(),
            Rdata::Port { lo: 0x11, hi: 0x22 }
        );
        // A wrong magic for the targeted variant is rejected.
        assert!(Rdata::decode_as_a(&[0x00, 0x09, 0, 0, 0, 0]).is_err());
        // The prefix is verified too.
        assert_eq!(
            Pre::decode_as_a(&[b'B', b'N', b'B', 0x01, 0xCA, 0xFE]).unwrap(),
            Pre::A(0xCAFE)
        );
        assert!(Pre::decode_as_a(&[b'X', b'N', b'B', 0x01, 0x00, 0x00]).is_err());
    }

    #[test]
    fn peek_variant_identifies_by_magic() {
        assert_eq!(
            Rdata::peek_variant(&[0x00, 0x01, 0, 0, 0, 0]).unwrap(),
            RdataKind::A
        );
        assert_eq!(Rdata::peek_variant(&[0x00, 0x00]).unwrap(), RdataKind::Ping);
        assert_eq!(
            Rdata::peek_variant(&[0x00, 0x09]).unwrap(),
            RdataKind::Other
        ); // -> catch-all
        assert_eq!(Chunk::peek_variant(b"IDAT\x00").unwrap(), ChunkKind::Data);
        // A closed set errors on an unknown magic.
        assert!(Closed::peek_variant(&[9, 0]).is_err());
        assert_eq!(Closed::peek_variant(&[1, 0x42]).unwrap(), ClosedKind::One);
    }

    #[test]
    fn decode_as_and_tagged_for_tag_enum() {
        let li = [0xAA, 0xBB, 0xCC, 0xDD];
        // decode_as takes the ctx (Login here ignores it); decode_tagged takes the selector.
        assert_eq!(
            Body::decode_as_login(&li, BodyCtx { kind: 0 }).unwrap(),
            Body::Login(0xAABB_CCDD)
        );
        assert_eq!(
            Body::decode_tagged(1, &li).unwrap(),
            Body::Login(0xAABB_CCDD)
        );
        assert_eq!(
            Body::decode_tagged(2, &[0x07]).unwrap(),
            Body::Data { n: 7 }
        );
    }

    // ── The exact slice entry points share one rule: a whole unread byte is an error,
    //    never silently dropped (a caller slicing a frame must learn it over-read). ──
    #[test]
    fn decode_as_variant_rejects_a_trailing_byte() {
        // Magic enum.
        assert_eq!(
            Rdata::decode_as_port(&[0x00, 0x02, 0x11, 0x22, 0xFF])
                .unwrap_err()
                .kind,
            ErrorKind::TrailingBytes { remaining: 1 }
        );
        // Tag (`ctx`) enum.
        assert_eq!(
            Body::decode_as_login(&[0xAA, 0xBB, 0xCC, 0xDD, 0xFF], BodyCtx { kind: 0 })
                .unwrap_err()
                .kind,
            ErrorKind::TrailingBytes { remaining: 1 }
        );
    }

    #[test]
    fn enum_decode_with_exact_rejects_a_trailing_byte() {
        assert_eq!(
            Body::decode_with_exact(&[0x07, 0xFF], BodyCtx { kind: 2 })
                .unwrap_err()
                .kind,
            ErrorKind::TrailingBytes { remaining: 1 }
        );
    }

    /// Hybrid dispatch tries the context tag first and then the wire signature on a miss.
    #[bin(big, ctx(kind: u8), tag = kind)]
    #[derive(Debug, PartialEq)]
    enum Hybrid {
        /// Sixteen-bit payload selected by context tag 1.
        #[bin(tag = 1)]
        Known(u16),

        /// Extension selected by its three-byte signature.
        #[bin(magic = b"EXT")]
        Extended {
            /// Subtype byte after the EXT signature.
            sub: u8,
        },

        /// Fallback retaining an unmatched signature and one byte.
        #[catch_all]
        Unknown {
            /// Original unmatched three-byte signature.
            magic: [u8; 3],

            /// Payload byte following the signature.
            #[br(count = 1)]
            rest: Vec<u8>,
        },
    }

    #[test]
    fn hybrid_tag_then_magic() {
        // kind=1 selects the tag variant — no wire discriminant.
        let known = Hybrid::decode_with_exact(&[0xAB, 0xCD], HybridCtx { kind: 1 }).unwrap();
        assert_eq!(known, Hybrid::Known(0xABCD));
        assert_eq!(known.to_bytes().unwrap(), [0xAB, 0xCD]);

        // An unmatched selector (kind=9) falls through to magic dispatch.
        let ext = Hybrid::decode_with_exact(b"EXT\x05", HybridCtx { kind: 9 }).unwrap();
        assert_eq!(ext, Hybrid::Extended { sub: 5 });
        assert_eq!(ext.to_bytes().unwrap(), b"EXT\x05");

        // Unknown magic -> the catch-all captures it.
        let unk = Hybrid::decode_with_exact(b"ZZZ\xFF", HybridCtx { kind: 9 }).unwrap();
        assert_eq!(
            unk,
            Hybrid::Unknown {
                magic: *b"ZZZ",
                rest: vec![0xFF],
            }
        );
        assert_eq!(unk.to_bytes().unwrap(), b"ZZZ\xFF");
    }

    /// Variable-length signatures matched by prefix. The raw fallback reads from the original
    /// cursor.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    enum Frame {
        /// User identifier following the LOGIN signature.
        #[bin(magic = b"LOGIN")]
        Login {
            /// Four-byte user identifier.
            user: u32,
        },

        /// BYE signature with no payload.
        #[bin(magic = b"BYE")]
        Bye,

        /// Two raw bytes starting at the unmatched position.
        #[catch_all]
        Unknown {
            /// First two bytes at the unconsumed position.
            #[br(count = 2)]
            raw: Vec<u8>,
        },
    }

    #[test]
    fn mixed_width_magic_dispatch() {
        let login = [b'L', b'O', b'G', b'I', b'N', 0xAA, 0xBB, 0xCC, 0xDD];
        assert_eq!(
            Frame::decode_exact(&login).unwrap(),
            Frame::Login { user: 0xAABB_CCDD }
        );
        assert_eq!(
            Frame::Login { user: 0xAABB_CCDD }.to_bytes().unwrap(),
            login
        );
        assert_eq!(Frame::decode_exact(b"BYE").unwrap(), Frame::Bye);
        assert_eq!(Frame::Bye.to_bytes().unwrap(), b"BYE");

        // Unknown: nothing matches, so the catch-all reads from the unconsumed start — the
        // bytes (including what would be a magic) live in its own field, and round-trip.
        let unk = [0xDE, 0xAD];
        assert_eq!(
            Frame::decode_exact(&unk).unwrap(),
            Frame::Unknown {
                raw: vec![0xDE, 0xAD]
            }
        );
        assert_eq!(
            Frame::Unknown {
                raw: vec![0xDE, 0xAD]
            }
            .to_bytes()
            .unwrap(),
            unk
        );
        assert_eq!(Frame::peek_variant(&login).unwrap(), FrameKind::Login);
        assert_eq!(Frame::peek_variant(&unk).unwrap(), FrameKind::Unknown);
    }

    /// Variable-length signatures at finite EOF. A short tail is a mismatch on both stream and
    /// slice sources, allowing fallback dispatch.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    enum Probe {
        /// PING signature without a payload.
        #[bin(magic = b"PING")]
        Ping,

        /// BYE signature without a payload.
        #[bin(magic = b"BYE")]
        Bye,

        /// Two-byte fallback when neither signature matches.
        #[catch_all]
        Unknown {
            /// Bytes consumed by the fallback, including the unmatched prefix.
            #[br(count = 2)]
            raw: Vec<u8>,
        },
    }

    #[test]
    fn a_short_tail_at_eof_dispatches_to_the_catch_all_on_every_finite_source() {
        use bnb::{BitBuf, BitReader, BufSource, SeekReader};
        use std::io::Cursor;

        let wire = b"PI";
        let unknown = Probe::Unknown {
            raw: b"PI".to_vec(),
        };
        assert_eq!(Probe::decode_exact(wire).unwrap(), unknown, "slice");
        assert_eq!(
            Probe::decode(&mut BitReader::new(wire)).unwrap(),
            unknown,
            "BitReader"
        );
        assert_eq!(
            Probe::decode(&mut SeekReader::new(Cursor::new(wire))).unwrap(),
            unknown,
            "SeekReader"
        );
        assert_eq!(
            Probe::decode(&mut BufSource::new(&wire[..])).unwrap(),
            unknown,
            "BufSource"
        );
        let mut buf = BitBuf::new();
        buf.push(wire).unwrap();
        assert_eq!(buf.pull_eof::<Probe>().unwrap(), Some(unknown), "BitBuf");
    }

    /// Signature dispatch with a length-prefixed fallback decoded from the original cursor when
    /// no signature matches.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    enum Wire {
        /// PING signature without a payload.
        #[bin(magic = b"PING")]
        Ping,

        /// PONG signature without a payload.
        #[bin(magic = b"PONG")]
        Pong,

        /// Length-prefixed body starting at the unmatched position.
        Raw {
            /// Number of payload bytes to consume.
            len: u8,

            /// Raw payload selected by the length.
            #[br(count = len)]
            body: Vec<u8>,
        },
    }

    #[test]
    fn typed_fallback_when_no_magic_matches() {
        assert_eq!(Wire::decode_exact(b"PING").unwrap(), Wire::Ping);
        assert_eq!(Wire::Pong.to_bytes().unwrap(), b"PONG");
        // Not PING/PONG -> the typed fallback parses from the start.
        let raw = [0x02, 0xAA, 0xBB];
        assert_eq!(
            Wire::decode_exact(&raw).unwrap(),
            Wire::Raw {
                len: 2,
                body: vec![0xAA, 0xBB]
            }
        );
        assert_eq!(
            Wire::Raw {
                len: 2,
                body: vec![0xAA, 0xBB]
            }
            .to_bytes()
            .unwrap(),
            raw
        );
        assert_eq!(Wire::peek_variant(b"PONG").unwrap(), WireKind::Pong);
        assert_eq!(Wire::peek_variant(&raw).unwrap(), WireKind::Raw);
    }

    /// Context-selected payloads whose signatures are verified during decoding and emitted
    /// during encoding. The selector itself consumes no wire bytes.
    #[bin(big, ctx(kind: u8), tag = kind)]
    #[derive(Debug, PartialEq)]
    enum Msg {
        /// Context tag 1 selects a four-byte value after the LI signature.
        #[bin(tag = 1, magic = b"LI")]
        Login(u32),

        /// Context tag 2 selects an empty payload without a wire signature.
        #[bin(tag = 2)]
        Ping,
    }

    #[test]
    fn tag_with_verification_magic() {
        // kind=1 selects Login; "LI" is then verified and the u32 read.
        let li = [b'L', b'I', 0xAA, 0xBB, 0xCC, 0xDD];
        let v = Msg::decode_with_exact(&li, MsgCtx { kind: 1 }).unwrap();
        assert_eq!(v, Msg::Login(0xAABB_CCDD));
        assert_eq!(v.to_bytes().unwrap(), li);

        // A bad signature for the selected variant is rejected.
        assert!(Msg::decode_with_exact(&[b'X', b'X', 0, 0, 0, 0], MsgCtx { kind: 1 }).is_err());

        // kind=2 selects Ping (no signature, no payload).
        assert_eq!(
            Msg::decode_with_exact(&[], MsgCtx { kind: 2 }).unwrap(),
            Msg::Ping
        );
        assert_eq!(Msg::Ping.to_bytes().unwrap(), Vec::<u8>::new());
    }

    /// Context tags distinguish identical wire signatures. Overlapping signatures of different
    /// widths use declaration order.
    #[bin(big, ctx(kind: u8), tag = kind)]
    #[derive(Debug, PartialEq)]
    enum SharedSignature {
        /// Context tag 1 selects the one-byte form after OK.
        #[bin(tag = 1, magic = b"OK")]
        Short(u8),

        /// Context tag 2 selects the two-byte form after OK.
        #[bin(tag = 2, magic = b"OK")]
        Long(u16),
    }

    /// Overlapping byte signatures checked in declaration order.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    enum PrefixMagic {
        /// Two-byte signature tried before its one-byte prefix.
        #[bin(magic = b"AB")]
        Long,

        /// Single-byte A signature tried after AB.
        #[bin(magic = b"A")]
        Short,
    }

    #[test]
    fn tag_variants_may_share_a_signature_and_magics_may_share_a_prefix() {
        let long =
            SharedSignature::decode_with_exact(b"OK\x01\x02", SharedSignatureCtx { kind: 2 });
        assert_eq!(long.unwrap(), SharedSignature::Long(0x0102));
        assert_eq!(SharedSignature::Short(9).to_bytes().unwrap(), b"OK\x09");
        assert_eq!(PrefixMagic::decode_exact(b"AB").unwrap(), PrefixMagic::Long);
        assert_eq!(PrefixMagic::decode_exact(b"A").unwrap(), PrefixMagic::Short);
    }

    /// Tagged and magic-selected cases sharing both signature and layout. The context selector
    /// takes priority.
    #[bin(big, ctx(kind: u8), tag = kind)]
    #[derive(Debug, PartialEq)]
    enum HybridSignature {
        /// Context tag 1 selects the OK signature and a word.
        #[bin(tag = 1, magic = b"OK")]
        Tagged(u16),

        /// The same signature and word selected by wire dispatch.
        #[bin(magic = b"OK")]
        ByMagic(u16),

        /// NO signature with no payload.
        #[bin(magic = b"NO")]
        Refused,
    }

    #[test]
    fn a_tag_variant_and_a_magic_variant_may_share_a_constant() {
        let decode = |bytes: &[u8], kind| {
            HybridSignature::decode_with_exact(bytes, HybridSignatureCtx { kind }).unwrap()
        };
        assert_eq!(decode(b"OK\x01\x02", 1), HybridSignature::Tagged(0x0102));
        assert_eq!(decode(b"OK\x01\x02", 9), HybridSignature::ByMagic(0x0102));
        assert_eq!(decode(b"NO", 9), HybridSignature::Refused);
        assert_eq!(
            HybridSignature::Tagged(0x0102).to_bytes().unwrap(),
            b"OK\x01\x02"
        );
        assert_eq!(
            HybridSignature::ByMagic(0x0102).to_bytes().unwrap(),
            b"OK\x01\x02"
        );
    }

    /// Two layouts sharing one wire signature. Ordinary dispatch chooses the first, while their
    /// named decoders select either layout directly.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    enum SharedMagic {
        /// Default one-byte interpretation of discriminator 1.
        #[bin(magic = 1u8)]
        Short {
            /// Single byte of the short form.
            a: u8,
        },

        /// Alternative three-byte interpretation selected by its named decoder.
        #[bin(magic = 1u8)]
        Long {
            /// Leading byte shared with the short form.
            a: u8,

            /// Additional sixteen-bit word of the long form.
            b: u16,
        },
    }

    #[test]
    fn variants_sharing_a_magic_with_different_fields_each_round_trip() {
        let short = SharedMagic::Short { a: 2 };
        let long = SharedMagic::Long { a: 2, b: 3 };
        assert_eq!(short.to_bytes().unwrap(), [1, 2]);
        assert_eq!(long.to_bytes().unwrap(), [1, 2, 0, 3]);

        assert_eq!(SharedMagic::decode_exact(&[1, 2]).unwrap(), short);
        assert_eq!(SharedMagic::decode_as_short(&[1, 2]).unwrap(), short);
        assert_eq!(SharedMagic::decode_as_long(&[1, 2, 0, 3]).unwrap(), long);
        assert!(
            SharedMagic::decode_exact(&[1, 2, 0, 3]).is_err(),
            "`decode` picks the first variant claiming the magic"
        );
    }

    /// Request and reply sharing the same wire form. The caller selects the named decoder for
    /// the expected direction.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    enum Exchange {
        /// Request interpretation of the shared frame.
        #[bin(magic = 1u8)]
        Req {
            /// Identifier sent with the request.
            id: u16,
        },

        /// Response interpretation of the shared frame.
        #[bin(magic = 1u8)]
        Resp {
            /// Identifier returned with the response.
            id: u16,
        },
    }

    /// Write-only counterpart for the two identical exchange frames.
    #[bin(big, write_only)]
    enum ExchangeOut {
        /// Request identifier preceded by discriminator 1.
        #[bin(magic = 1u8)]
        Req(u16),

        /// Response identifier preceded by the same discriminator.
        #[bin(magic = 0x01u8)]
        Resp(u16),
    }

    #[test]
    fn variants_sharing_a_magic_and_fields_decode_as_the_first_declared() {
        let bytes = [1, 0, 7];
        assert_eq!(
            Exchange::decode_exact(&bytes).unwrap(),
            Exchange::Req { id: 7 },
            "`decode` takes the first declared variant claiming the magic"
        );
        assert_eq!(
            Exchange::decode_as_resp(&bytes).unwrap(),
            Exchange::Resp { id: 7 }
        );
        assert_eq!(Exchange::Req { id: 7 }.to_bytes().unwrap(), bytes);
        assert_eq!(Exchange::Resp { id: 7 }.to_bytes().unwrap(), bytes);

        assert_eq!(ExchangeOut::Req(7).to_bytes().unwrap(), bytes);
        assert_eq!(ExchangeOut::Resp(7).to_bytes().unwrap(), bytes);
    }

    // ── Variant-field directives still work under the new dispatch. ──

    /// Union whose catch-all reads its own length and recomputes it from the payload during
    /// encoding.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    enum Tlv {
        /// Empty payload following tag 1.
        #[bin(magic = 1u8)]
        Ping,

        /// Unknown tag with a counted byte payload.
        #[catch_all]
        Unknown {
            /// Original tag byte.
            magic: u8,

            /// Byte count recomputed from the body on write.
            #[br(temp)]
            #[bw(calc = u8::try_from(body.len()).unwrap())]
            len: u8,

            /// Raw bytes selected by the count.
            #[br(count = len)]
            body: Vec<u8>,
        },
    }

    #[test]
    fn temp_calc_length_on_a_catch_all_field() {
        let bytes = [0x09, 0x03, 0xAA, 0xBB, 0xCC]; // magic 9, len 3, 3 payload bytes
        let v = Tlv::decode_exact(&bytes).unwrap();
        assert_eq!(
            v,
            Tlv::Unknown {
                magic: 9,
                body: vec![0xAA, 0xBB, 0xCC],
            }
        );
        assert_eq!(v.to_bytes().unwrap(), bytes);
    }

    /// Child whose byte count comes from a sibling in the enclosing variant.
    #[bin(big, ctx(n: u8))]
    #[derive(Debug, PartialEq)]
    struct SizedBlob {
        /// Payload bytes selected by the external count.
        #[br(count = n)]
        bytes: Vec<u8>,
    }

    /// Union forwarding a sibling length to its child.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    enum Framed {
        /// Nested payload preceded by an explicit byte count.
        #[bin(magic = 1u8)]
        Blob {
            /// Count forwarded to the child decoder.
            n: u8,

            /// Child decoded with the preceding count.
            #[br(ctx { n })]
            data: SizedBlob,
        },
    }

    #[test]
    fn ctx_on_a_variant_field() {
        let bytes = [0x01, 0x02, 0xAA, 0xBB]; // magic 1, n=2, two payload bytes
        let f = Framed::decode_exact(&bytes).unwrap();
        assert_eq!(
            f,
            Framed::Blob {
                n: 2,
                data: SizedBlob {
                    bytes: vec![0xAA, 0xBB],
                },
            }
        );
        assert_eq!(f.to_bytes().unwrap(), bytes);
    }

    /// Raw-identifier variant whose named decoder uses the identifier without its raw prefix.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    enum RawVariant {
        /// One-byte payload after discriminator 1, decoded by the generated type-named method.
        #[bin(magic = 1u8)]
        r#Type(u8),
    }

    #[test]
    fn a_raw_identifier_variant_gets_an_unprefixed_decode_helper() {
        assert_eq!(
            RawVariant::decode_as_type(&[1, 7]).unwrap(),
            RawVariant::r#Type(7)
        );
        assert_eq!(RawVariant::r#Type(7).to_bytes().unwrap(), [1, 7]);
    }

    /// Overlapping signatures with a two-byte fallback. All readers choose the first matching
    /// prefix in declaration order, including when less than the longest signature is buffered.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    enum Mixed {
        /// One payload byte after the AB signature.
        #[bin(magic = b"AB")]
        Short(u8),

        /// Six-byte signature shadowed in ordinary dispatch by its earlier two-byte prefix.
        #[bin(magic = b"ABCDEF")]
        Shadowed(u8),

        /// One byte following the CDEFGH signature.
        #[bin(magic = b"CDEFGH")]
        Long(u8),

        /// Shorter CD signature tried after CDEFGH.
        #[bin(magic = b"CD")]
        Prefix(u8),

        /// Two raw bytes when none of the signatures match.
        Other {
            /// First byte at the unmatched position.
            tag: u8,

            /// Second byte at the unmatched position.
            value: u8,
        },
    }

    /// `Mixed` on a complete `input`, worked out by hand: the value and the bytes it took,
    /// or `None` when the chosen variant runs out of input.
    fn mixed_by_hand(input: &[u8]) -> Option<(Mixed, usize)> {
        type Variant = fn(u8) -> Mixed;
        let magics: [(&[u8], Variant); 4] = [
            (b"AB", Mixed::Short),
            (b"ABCDEF", Mixed::Shadowed),
            (b"CDEFGH", Mixed::Long),
            (b"CD", Mixed::Prefix),
        ];
        for (magic, variant) in magics {
            if let Some(rest) = input.strip_prefix(magic) {
                return rest.first().map(|&v| (variant(v), magic.len() + 1));
            }
        }
        match *input {
            [tag, value, ..] => Some((Mixed::Other { tag, value }, 2)),
            _ => None,
        }
    }

    /// `Mixed` decoded from `source`, which starts at bit `from`: the value and the bytes
    /// consumed, or `None` for any error.
    fn mixed_through<S: bnb::SeekSource>(mut source: S, from: usize) -> Option<(Mixed, usize)> {
        use bnb::BitDecode;
        let value = Mixed::bit_decode(&mut source).ok()?;
        Some((value, (source.bit_pos() - from) / 8))
    }

    #[test]
    fn mixed_width_magics_pick_the_same_variant_through_every_reader() {
        use bnb::{BitBuf, BitOrder, BitReader, Source};

        // Every string of up to four of these bytes, then each magic whole, cut short and
        // with one byte changed, alone and with bytes after it: inputs shorter than the
        // longest magic, exactly as long, and longer.
        let alphabet = *b"ABCDEFGHX";
        let mut inputs: Vec<Vec<u8>> = vec![Vec::new()];
        let mut level = inputs.clone();
        for _ in 0..4 {
            level = level
                .iter()
                .flat_map(|head| alphabet.map(|byte| [&head[..], &[byte]].concat()))
                .collect();
            inputs.extend(level.iter().cloned());
        }
        for magic in [&b"AB"[..], b"ABCDEF", b"CDEFGH", b"CD"] {
            for cut in 0..=magic.len() {
                for tail in [&b""[..], b"\x07", b"\x07\x08\x09\x0A\x0B\x0C\x0D"] {
                    inputs.push([&magic[..cut], tail].concat());
                }
            }
            for flip in 0..magic.len() {
                let mut near = [magic, &b"\x07\x08\x09\x0A\x0B\x0C\x0D"[..]].concat();
                near[flip] ^= 0x20;
                inputs.push(near);
            }
        }

        for input in &inputs {
            let expected = mixed_by_hand(input);
            let context = format!("input {input:02X?}");
            for order in [BitOrder::Msb, BitOrder::Lsb] {
                let got = mixed_through(BitReader::with_order(input, order), 0);
                assert_eq!(got, expected, "{context}, slice {order:?}");
            }
            // A window that ends where the input does, over a buffer that goes on: the
            // window's end falls inside a magic the buffer could still lend.
            let padded = [&[0xEE][..], input, b"ABCDEFGH"].concat();
            let mut reader = BitReader::new(&padded);
            reader.seek_to_bit(8).unwrap();
            let got = mixed_through(reader.limit_bytes(input.len()).unwrap(), 8);
            assert_eq!(got, expected, "{context}, window");

            let mut buffer = BitBuf::new();
            buffer.push(input).unwrap();
            assert_eq!(mixed_through(buffer, 0), expected, "{context}, BitBuf");

            #[cfg(feature = "bytes")]
            {
                let reader = bnb::BytesReader::new(input.clone().into());
                assert_eq!(mixed_through(reader, 0), expected, "{context}, BytesReader");
            }

            // A prefix decode waits while a longer magic could still arrive, so it is
            // compared only once the longest magic and its payload are all there.
            if input.len() > 6 {
                let got = Mixed::decode_prefix(input).ok();
                assert_eq!(got, expected, "{context}, prefix");
            }
        }
    }
}
