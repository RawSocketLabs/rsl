//! Contract tests — golden wire vectors carried from the reference implementation, the
//! decode-fidelity anchor for the bnb rewrite. Real DNS bytes must decode to the correct
//! structure; uncompressed messages must round-trip byte-identically.

mod integration {
    use dns::{Label, Message, Name, RData, RType};
    use std::collections::HashSet;
    use std::net::Ipv4Addr;

    /// An `example.com`/`www.example.com` A response, **uncompressed** on the wire.
    #[test]
    fn uncompressed_a_response_decodes_and_round_trips() {
        let wire = [
            0x12, 0x34, 0x81, 0x80, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x07, b'e',
            b'x', b'a', b'm', b'p', b'l', b'e', 0x03, b'c', b'o', b'm', 0x00, 0x00, 0x01, 0x00,
            0x01, 0x03, b'w', b'w', b'w', 0x07, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 0x03,
            b'c', b'o', b'm', 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x3c, 0x00, 0x04,
            0x01, 0x02, 0x03, 0x04,
        ];
        let msg = Message::decode_exact(&wire).unwrap();

        assert_eq!(msg.header.id, 0x1234);
        assert!(msg.header.is_response());
        assert_eq!(msg.questions.len(), 1);
        assert_eq!(msg.questions[0].name.to_string(), "example.com");
        assert_eq!(msg.questions[0].qtype, dns::QType::A);

        assert_eq!(msg.answers.len(), 1);
        assert_eq!(msg.answers[0].name.to_string(), "www.example.com");
        assert_eq!(msg.answers[0].rtype, RType::A);
        assert_eq!(msg.answers[0].ttl, 0x3c);
        assert_eq!(msg.answers[0].data, RData::A(Ipv4Addr::new(1, 2, 3, 4)));

        // Uncompressed in → uncompressed out, byte-identical.
        assert_eq!(msg.to_bytes().unwrap(), wire);
    }

    /// A **compressed** response (`0xC0` pointers + a CNAME whose RDATA is a pointer).
    /// Decode must resolve every name inline; re-encode is uncompressed (not byte-equal).
    #[test]
    fn compressed_response_resolves_names_inline() {
        /// DNS-over-TCP frame used to test the codec inside a length-delimited message.
        #[bnb::bin(big)]
        #[derive(Debug)]
        struct TcpEnvelope {
            /// Encoded DNS message following its two-byte length.
            #[brw(count_prefix = u16)]
            body: Vec<u8>,
        }

        let wire = [
            0x12, 0x34, 0x81, 0x80, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x07, b'e',
            b'x', b'a', b'm', b'p', b'l', b'e', 0x03, b'c', b'o', b'm', 0x00, 0x00, 0x01, 0x00,
            0x01, 0x03, b'w', b'w', b'w', 0xc0, 0x0c, 0x00, 0x05, 0x00, 0x01, 0x00, 0x00, 0x00,
            0x3c, 0x00, 0x02, 0xc0, 0x1d, 0xc0, 0x1d, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00,
            0x3c, 0x00, 0x04, 0x01, 0x02, 0x03, 0x04,
        ];
        let msg = Message::decode_exact(&wire).unwrap();

        assert_eq!(msg.questions[0].name.to_string(), "example.com");
        assert_eq!(msg.answers.len(), 2);

        // Answer 1: name `www` + pointer(0x0C=example.com) → www.example.com; CNAME RDATA
        // is a pointer(0x1D) → www.example.com.
        assert_eq!(msg.answers[0].name.to_string(), "www.example.com");
        assert_eq!(msg.answers[0].rtype, RType::CNAME);
        let RData::Cname(target) = &msg.answers[0].data else {
            panic!("expected CNAME, got {:?}", msg.answers[0].data);
        };
        assert_eq!(target.to_string(), "www.example.com");

        let owner = &msg.answers[0].name;
        let spelling = owner.encoded_name();
        assert!(
            matches!(spelling.labels(), [Label::Literal {bytes:www,..}, Label::Pointer {target:p,..}]
            if www == b"www" && p.offset() == 12)
        );
        assert_eq!(spelling.byte_len(), 6);
        assert_eq!(owner.byte_len(), 17);
        assert!(
            matches!(target.encoded_name().labels(), [Label::Pointer {target:p,..}] if p.offset() == 29)
        );
        let literal: Name = "www.example.com".parse().unwrap();
        assert_eq!(HashSet::from([owner, target, &literal]).len(), 1);

        // RFC 1035 §4.2.2 TCP framing: own the u16-length envelope first, then decode
        // the compressed DNS message at offset zero (compression pointers are relative
        // to that message, not the accumulating stream buffer).
        let prefix = u16::try_from(wire.len()).unwrap().to_be_bytes();
        let mut framed = prefix.to_vec();
        framed.extend_from_slice(&wire);
        for split in 1..framed.len() {
            let mut buffer = bnb::BitBuf::bounded(framed.len() * 2);
            buffer.push(&framed[..split]).unwrap();
            assert!(
                buffer
                    .try_pull::<TcpEnvelope>()
                    .unwrap_err()
                    .is_incomplete()
            );
            buffer.push(&framed[split..]).unwrap();
            buffer.push(&framed).unwrap();
            for compact in [false, true] {
                if compact {
                    buffer.compact();
                }
                let envelope = buffer.try_pull::<TcpEnvelope>().unwrap();
                assert_eq!(envelope.body, wire);
                assert_eq!(Message::decode_exact(&envelope.body).unwrap(), msg);
            }
            assert!(buffer.is_empty());
        }
        // The outer envelope is authoritative, even when a complete inner DNS packet
        // is already buffered: a larger length must not expose it prematurely.
        let mut buffer = bnb::BitBuf::new();
        buffer
            .push(&(u16::try_from(wire.len()).unwrap() + 1).to_be_bytes())
            .unwrap();
        buffer.push(&wire).unwrap();
        assert!(
            buffer
                .try_pull::<TcpEnvelope>()
                .unwrap_err()
                .is_incomplete()
        );
        assert!(buffer.pull_eof::<TcpEnvelope>().is_err());
        // A short envelope may be complete but the contained DNS message is truncated;
        // the next byte is retained for the outer caller, never borrowed by inner decode.
        let mut buffer = bnb::BitBuf::new();
        buffer
            .push(&(u16::try_from(wire.len()).unwrap() - 1).to_be_bytes())
            .unwrap();
        buffer.push(&wire).unwrap();
        let envelope = buffer.try_pull::<TcpEnvelope>().unwrap();
        assert!(Message::decode_exact(&envelope.body).is_err());
        assert_eq!(buffer.try_pull::<u8>().unwrap(), *wire.last().unwrap());

        // Answer 2: name pointer(0x1D) → www.example.com; A = 1.2.3.4.
        assert_eq!(msg.answers[1].name.to_string(), "www.example.com");
        assert_eq!(msg.answers[1].data, RData::A(Ipv4Addr::new(1, 2, 3, 4)));

        // A decoded compressed message re-encodes uncompressed — and that uncompressed
        // form itself round-trips.
        let reencoded = msg.to_bytes().unwrap();
        assert_eq!(&reencoded[54..56], &[0, 17]);
        let mut expanded = msg.clone();
        expanded.answers[0].rdlength = dns::WireLen::set(17);
        assert_eq!(Message::decode_exact(&reencoded).unwrap(), expanded);
    }

    /// An unknown record type keeps its raw RDATA (dual-use: never misparsed).
    #[test]
    fn unknown_rtype_preserves_raw_rdata() {
        // Header (qd=0 an=1), then: root name, TYPE=9999, CLASS=IN, TTL=0, RDLENGTH=3, 3 bytes.
        let wire = [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, // header
            0x00, // root name
            0x27, 0x0f, // TYPE = 9999
            0x00, 0x01, // CLASS = IN
            0x00, 0x00, 0x00, 0x00, // TTL
            0x00, 0x03, // RDLENGTH = 3
            0xDE, 0xAD, 0xBE, // RDATA
        ];
        let msg = Message::decode_exact(&wire).unwrap();
        assert_eq!(
            msg.answers[0].data,
            RData::Custom {
                rtype: RType::Custom(9999),
                bytes: vec![0xDE, 0xAD, 0xBE],
            }
        );
        assert_eq!(msg.to_bytes().unwrap(), wire); // raw bytes survive a round-trip
    }

    // A `www.example.com` A response whose question and answer names are identical, so
    // encode-side compression can point the answer's name at the question's.
    fn repeated_name_response() -> Message {
        use dns::{Header, QClass, QType, Question, RClass, Record, State};
        let q = Question::builder()
            .name_str("www.example.com")
            .unwrap()
            .qtype(QType::A)
            .qclass(QClass::Internet)
            .build()
            .unwrap();
        let a = Record::builder_for("www.example.com", RData::A(Ipv4Addr::new(1, 2, 3, 4)))
            .class(RClass::Internet)
            .ttl(60)
            .build()
            .unwrap();
        let header = Header::builder()
            .id(0x1234)
            .state(State::new().with_response(true))
            .build()
            .unwrap();
        Message::builder()
            .header(header)
            .questions(vec![q])
            .answers(vec![a])
            .build()
            .unwrap()
    }

    #[test]
    fn compressed_encode_is_shorter_and_round_trips() {
        let msg = repeated_name_response();
        let plain = msg.to_bytes().unwrap();
        let compressed = msg.to_compressed_bytes().unwrap();

        // The repeated name collapses to a pointer, so the compressed form is smaller.
        assert!(
            compressed.len() < plain.len(),
            "compressed {} !< plain {}",
            compressed.len(),
            plain.len()
        );
        // Both forms decode to the same message. (A decoded message carries Set counts
        // while `msg` carries Auto, so compare the round-tripped *bytes* — bnb's real
        // round-trip contract — not the structs.)
        assert_eq!(
            Message::decode_exact(&compressed)
                .unwrap()
                .to_bytes()
                .unwrap(),
            plain
        );
        assert_eq!(
            Message::decode_exact(&plain).unwrap().to_bytes().unwrap(),
            plain
        );
    }

    #[test]
    fn compressed_encode_keeps_rdlength_honest_for_name_bearing_rdata() {
        // A CNAME whose target (`example.com`) already appears as the question name, so the
        // owner name compresses — but the RDATA name must NOT (RFC 3597), or `rdlength`
        // (derived from the uncompressed size) would disagree with the written bytes.
        use dns::{Header, QClass, QType, Question, RClass, Record, State};
        let q = Question::builder()
            .name_str("example.com")
            .unwrap()
            .qtype(QType::A)
            .qclass(QClass::Internet)
            .build()
            .unwrap();
        let cname = Record::builder_for(
            "www.example.com",
            RData::Cname("example.com".parse().unwrap()),
        )
        .class(RClass::Internet)
        .ttl(60)
        .build()
        .unwrap();
        let msg = Message::builder()
            .header(
                Header::builder()
                    .id(1)
                    .state(State::new().with_response(true))
                    .build()
                    .unwrap(),
            )
            .questions(vec![q])
            .answers(vec![cname])
            .build()
            .unwrap();
        let compressed = msg.to_compressed_bytes().unwrap();
        let back = Message::decode_exact(&compressed).unwrap();
        // `example.com` uncompressed = 07 e x a m p l e 03 c o m 00 = 13 bytes.
        assert_eq!(
            back.answers[0].rdlength.to_count(),
            13,
            "rdlength matches the uncompressed RDATA name it actually wrote"
        );
        assert_eq!(
            back.answers[0].data,
            RData::Cname("example.com".parse().unwrap())
        );
        // And the frame round-trips through a full decode/encode.
        assert_eq!(
            Message::decode_exact(&compressed)
                .unwrap()
                .to_bytes()
                .unwrap(),
            msg.to_bytes().unwrap()
        );
    }

    #[test]
    fn compressed_encode_points_the_answer_name_at_the_question() {
        // A controlled golden: the answer's name (offset 33) becomes a 2-byte pointer to
        // the question's name at offset 12 (0xc0 0x0c), not a repeated 17-byte name.
        let compressed = repeated_name_response().to_compressed_bytes().unwrap();
        let expected = [
            0x12, 0x34, 0x80, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, // header
            0x03, b'w', b'w', b'w', 0x07, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 0x03, b'c',
            b'o', b'm', 0x00, 0x00, 0x01, 0x00, 0x01, // question www.example.com A IN
            0xc0, 0x0c, // answer name = pointer to offset 12
            0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x3c, 0x00, 0x04, 0x01, 0x02, 0x03,
            0x04, // A IN ttl=60 rdlen=4 1.2.3.4
        ];
        assert_eq!(compressed, expected);
    }
}
