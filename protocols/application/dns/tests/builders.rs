//! Construction through the public DNS builders.

use dns::{
    DnsError, Header, Message, Mx, Name, QClass, QType, Question, RClass, RData, RType, Record,
    RecordBuilder, Soa, State, WireLen,
};

#[test]
fn message_builder_defaults_empty_sections_and_derives_counts() {
    let header = Header::builder()
        .id(0x1234)
        .state(State::new())
        .build()
        .unwrap();
    let empty = Message::builder().header(header).build().unwrap();
    assert_eq!(
        empty.to_bytes().unwrap(),
        [0x12, 0x34, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );

    let question = Question::builder()
        .name_str("example.com")
        .unwrap()
        .qtype(QType::A)
        .build()
        .unwrap();
    let query = Message::builder()
        .header(header)
        .questions(vec![question])
        .build()
        .unwrap();
    let wire = query.to_bytes().unwrap();
    assert_eq!(&wire[4..12], &[0, 1, 0, 0, 0, 0, 0, 0]);
    assert_eq!(&wire[wire.len() - 4..], &[0, 1, 0, 1]);
    assert_eq!(
        Message::decode_exact(&wire).unwrap().questions,
        query.questions
    );
}

#[test]
fn record_builder_derives_and_round_trips_every_data_variant() {
    let mx = Mx::builder()
        .preference(10)
        .exchange_str("mail.example.com")
        .unwrap()
        .build()
        .unwrap();
    let soa = Soa::builder()
        .mname_str("ns.example.com")
        .unwrap()
        .rname_str("admin.example.com")
        .unwrap()
        .serial(1)
        .refresh(2)
        .retry(3)
        .expire(4)
        .minimum(5)
        .build()
        .unwrap();

    let cases = [
        (RData::A(core::net::Ipv4Addr::LOCALHOST), 1u16),
        (RData::Aaaa(core::net::Ipv6Addr::LOCALHOST), 28),
        (RData::Ns(Name::root()), 2),
        (RData::Cname(Name::root()), 5),
        (RData::Ptr(Name::root()), 12),
        (RData::Soa(soa), 6),
        (RData::Mx(mx), 15),
        (
            RData::Txt {
                bytes: vec![1, b'x'],
            },
            16,
        ),
        (
            RData::Srv {
                priority: 1,
                weight: 2,
                port: 80,
                target: vec![0],
            },
            33,
        ),
        (
            RData::Caa {
                flags: 0,
                tag_length: 5,
                tag: b"issue".to_vec(),
                value: vec![],
            },
            257,
        ),
        (RData::Opt { bytes: vec![] }, 41),
        (
            RData::Custom {
                rtype: RType::DNSKEY,
                bytes: vec![1, 2],
            },
            48,
        ),
        (
            RData::Custom {
                rtype: RType::Custom(65000),
                bytes: vec![3, 4],
            },
            65000,
        ),
    ];
    for (data, expected_type) in cases {
        let record = Record::builder_for(".", data.clone()).build().unwrap();
        assert_eq!(u16::from(record.rtype), expected_type, "type for {data:?}");
        let wire = record.to_bytes().unwrap();
        assert_eq!(
            &wire[1..3],
            &expected_type.to_be_bytes(),
            "wire type for {data:?}"
        );
        let decoded = Record::decode_exact(&wire).unwrap();
        assert_eq!(decoded.data, data, "round-trip for type {expected_type}");
    }
}

#[test]
fn string_name_setters_reject_invalid_names() {
    assert!(Question::builder().name_str("bad..name").is_err());
    assert!(Mx::builder().exchange_str("bad..name").is_err());
    assert!(Soa::builder().mname_str("bad..name").is_err());
    assert!(Soa::builder().rname_str("bad..name").is_err());
}

#[test]
fn builders_preserve_explicit_wire_overrides() {
    let question = Question::builder()
        .name_str("example.com")
        .unwrap()
        .qtype(QType::A)
        .qclass(QClass::Any)
        .build()
        .unwrap();
    let header = Header::builder()
        .id(1)
        .state(State::new())
        .qdcount(WireLen::set(7))
        .build()
        .unwrap();
    let message = Message::builder()
        .header(header)
        .questions(vec![question])
        .build()
        .unwrap();
    let wire = message.to_bytes().unwrap();
    assert_eq!(&wire[4..6], &[0, 7]);
    assert_eq!(&wire[wire.len() - 2..], &[0, 255]);

    let record = Record::builder()
        .name(Name::root())
        .rtype(RType::A)
        .class(RClass::Internet)
        .ttl(60)
        .rdlength(WireLen::set(8))
        .data(RData::A(core::net::Ipv4Addr::LOCALHOST))
        .build_as_specified()
        .unwrap();
    let wire = record.to_bytes().unwrap();
    assert_eq!(&wire[9..11], &[0, 8]);
    assert_eq!(wire.len(), 15);
}

fn address_record(rtype: RType) -> RecordBuilder {
    Record::builder()
        .name(Name::root())
        .rtype(rtype)
        .class(RClass::Internet)
        .ttl(0)
        .data(RData::A(core::net::Ipv4Addr::LOCALHOST))
}

#[test]
fn checked_build_and_revalidation_report_the_same_type_mismatch() {
    let mismatch = |result| {
        matches!(
            result,
            Err(DnsError::RecordTypeMismatch {
                declared: RType::AAAA,
                actual: RType::A
            })
        )
    };
    assert!(mismatch(address_record(RType::AAAA).build().map(|_| ())));
    let record = address_record(RType::AAAA).build_as_specified().unwrap();
    assert_eq!(record.rtype, RType::AAAA);
    assert!(matches!(record.data, RData::A(_)));
    assert!(mismatch(record.validate()));

    let mut record = address_record(RType::Custom(1)).build().unwrap();
    assert_eq!(record.rtype, RType::A);
    record.rtype = RType::Custom(1);
    record.validate().unwrap();
}

#[test]
fn both_build_paths_require_fields_and_a_valid_owner() {
    for result in [
        Record::builder().build(),
        Record::builder().build_as_specified(),
    ] {
        assert!(matches!(
            result,
            Err(DnsError::Builder(bnb::BuilderError::MissingField("name")))
        ));
    }
    let invalid_owner =
        || Record::builder_for("bad..example", RData::A(core::net::Ipv4Addr::LOCALHOST));
    for result in [
        invalid_owner().build(),
        invalid_owner().build_as_specified(),
    ] {
        assert!(matches!(result, Err(DnsError::NotRepresentable(_))));
    }
}

#[test]
fn both_build_paths_enforce_wire_widths() {
    let opt = |len| {
        Record::builder_for(
            ".",
            RData::Opt {
                bytes: vec![0; len],
            },
        )
    };
    let max = usize::from(u16::MAX);
    assert_eq!(
        opt(max).build().unwrap(),
        opt(max).build_as_specified().unwrap()
    );
    for result in [opt(max + 1).build(), opt(max + 1).build_as_specified()] {
        assert!(matches!(result, Err(DnsError::Codec(_))));
    }

    let srv = RData::Srv {
        priority: 0,
        weight: 0,
        port: 0,
        target: vec![0; max - 5],
    };
    let caa = RData::Caa {
        flags: 0,
        tag_length: 0,
        tag: vec![0; 256],
        value: vec![],
    };
    for data in [srv, caa] {
        assert!(matches!(
            Record::builder_for(".", data).build_as_specified(),
            Err(DnsError::Codec(_))
        ));
    }
}
