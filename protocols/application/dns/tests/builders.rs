//! Construction through the public DNS builders.

use dns::{
    Header, Message, Mx, Name, QClass, QType, Question, RClass, RData, RType, Record, Soa, State,
    WireLen,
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
fn generated_builders_preserve_explicit_wire_overrides() {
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
        .build()
        .unwrap();
    let wire = record.to_bytes().unwrap();
    assert_eq!(&wire[9..11], &[0, 8]);
    assert_eq!(wire.len(), 15);
}
