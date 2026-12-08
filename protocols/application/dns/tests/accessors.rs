//! The typed read accessors on `Message` — extract answer records by `RData` variant.

mod integration {
    use dns::{Header, Message, QClass, QType, Question, RData, RType, Record, State};
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn record(name: &str, rtype: RType, data: RData) -> Record {
        let record = Record::builder_for(name, data).ttl(60).build().unwrap();
        assert_eq!(record.rtype, rtype);
        record
    }

    fn response(answers: Vec<Record>) -> Message {
        let header = Header::builder()
            .id(0x1234)
            .state(State::new().with_response(true))
            .build()
            .unwrap();
        let q = Question::builder()
            .name_str("example.com")
            .unwrap()
            .qtype(QType::A)
            .qclass(QClass::Internet)
            .build()
            .unwrap();
        Message::builder()
            .header(header)
            .questions(vec![q])
            .answers(answers)
            .build()
            .unwrap()
    }

    #[test]
    fn typed_accessors_extract_by_rdata_variant() {
        let msg = response(vec![
            record("example.com", RType::A, RData::A(Ipv4Addr::new(1, 2, 3, 4))),
            record("example.com", RType::A, RData::A(Ipv4Addr::new(5, 6, 7, 8))),
            record("example.com", RType::AAAA, RData::Aaaa(Ipv6Addr::LOCALHOST)),
            record(
                "example.com",
                RType::CNAME,
                RData::Cname("cdn.example.com".parse().unwrap()),
            ),
        ]);

        assert_eq!(
            msg.a_records(),
            vec![Ipv4Addr::new(1, 2, 3, 4), Ipv4Addr::new(5, 6, 7, 8)]
        );
        assert_eq!(msg.aaaa_records(), vec![Ipv6Addr::LOCALHOST]);
        assert_eq!(msg.cnames().len(), 1);
        assert_eq!(msg.cnames()[0].to_string(), "cdn.example.com");
        assert_eq!(msg.mx_records(), [] as [&dns::Mx; 0]);
        // `records(rtype)` filters by the declared type.
        assert_eq!(msg.records(RType::A).count(), 2);
        assert_eq!(msg.records(RType::AAAA).count(), 1);
    }

    #[test]
    fn empty_answers_give_empty_views() {
        let msg = response(vec![]);
        assert_eq!(msg.a_records(), [] as [std::net::Ipv4Addr; 0]);
        assert_eq!(msg.aaaa_records(), [] as [std::net::Ipv6Addr; 0]);
        assert_eq!(msg.records(RType::A).count(), 0);
    }
}
