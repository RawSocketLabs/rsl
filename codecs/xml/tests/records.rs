//! Provisional delivery, selection and resource boundaries for a single document.
#![cfg(feature = "derive")]
use xml::{
    DecodeError as E, Decoder, Error, ErrorKind as K, ExtensionPolicy, Fidelity, Limits, Name,
    QName, RawElement, RecordStream, xml,
};

#[xml]
#[derive(Debug, PartialEq)]
struct Row {
    #[xml(attribute)]
    id: u32,

    #[xml(text)]
    value: String,
}

fn rows() -> RecordStream<Row> {
    Decoder::default().records().under(["r"]).build().unwrap()
}

fn run(mut stream: RecordStream<Row>, chunks: &[&[u8]], ids: &mut Vec<u32>) -> Result<usize, E> {
    for chunk in chunks {
        stream.receive(chunk)?;
        while let Some(row) = stream.next_owned()? {
            ids.push(row.id);
        }
    }
    Ok(stream.finish()?.records)
}

#[test]
fn provisional_before_close_retry_and_seal() {
    let mut stream = rows();
    for piece in [
        b"".as_slice(),
        b" ",
        b"<r count='1'>",
        b"<Row id='1'>a&amp;",
    ] {
        stream.receive(piece).unwrap();
        assert!(matches!(
            stream.finish(),
            Err(E::Xml(Error {
                kind: K::Incomplete,
                ..
            }))
        ));
    }
    stream.receive(b"b</Row>").unwrap();
    assert_eq!(stream.finish().unwrap_err(), E::Undrained);
    let row = stream.next_owned().unwrap().unwrap();
    assert_eq!(row.value, "a&b");
    assert!(stream.next_owned().unwrap().is_none());
    stream.receive(b"</r><!--end--><?ok?>").unwrap();
    let result = stream.finish().unwrap();
    assert_eq!(result.records, 1);
    assert_eq!(result.attribute::<u32>("count"), Ok(1));
    assert_eq!(result.attribute::<u32>("missing"), Err(E::Missing));
    assert_eq!(stream.next_owned(), Err(E::Unexpected));
    assert_eq!(stream.receive(b"x"), Err(E::Unexpected));
    assert_eq!(stream.finish().unwrap_err(), E::Unexpected);
}

#[test]
fn empty_is_distinct_from_missing_duplicate_and_decoy() {
    let build = || {
        Decoder::default()
            .records::<Row>()
            .under(["r", "body", "data"])
            .build()
            .unwrap()
    };
    for (wire, expected) in [
        ("<r><body><data/></body></r>", Ok(0)),
        (
            "<r><other><body><data/></body></other></r>",
            Err(E::Missing),
        ),
        ("<r><body><data/></body><body/></r>", Err(E::Duplicate)),
        ("<r><body><data/><data/></body></r>", Err(E::Duplicate)),
        ("<r><body><fault/></body></r>", Err(E::Missing)),
        ("<wrong/>", Err(E::Unexpected)),
        ("<r><body><data>text</data></body></r>", Err(E::Unexpected)),
    ] {
        assert_eq!(
            run(build(), &[wire.as_bytes()], &mut vec![]),
            expected,
            "{wire}"
        );
    }
    let mut stream = build();
    stream.receive(br#"<r xmlns:p="urn:outer"><body><data xmlns:p="urn:inner" kind="p:Bar" p:count="0"/></body></r>"#).unwrap();
    let result = stream.finish().unwrap();
    assert_eq!(
        result.attribute::<QName>("kind").unwrap().name(),
        Name::new("urn:inner", "Bar")
    );
    assert_eq!(result.attribute::<u32>(("urn:inner", "count")), Ok(0));
}

#[test]
fn every_split_preserves_prefix_and_absolute_error() {
    let prefix = "\u{feff}<?xml version='1.0'?><r><!-- > --><?test a?><skip a='>'><Row/></skip><Row id='7'>測&amp;<![CDATA[📡]]></Row>";
    for suffix in [
        b"</r>".as_slice(),
        b"</r>\xff",
        b"<Row id='8'>\xff</Bad></r>",
        b"<skip a='1' a='2'/>",
        b"<skip>&unknown;</skip>",
        b"<Row id='bad'/>",
        b"</r><r/>",
        b"</bad>",
        b"<Row id='9'>",
        b"<?xml version='1.0'?></r>",
    ] {
        let wire = [prefix.as_bytes(), suffix].concat();
        let expected = run(rows(), &[&wire], &mut vec![]);
        assert_eq!(expected.is_ok(), suffix == b"</r>", "{expected:?}");
        if let Err(E::Xml(e)) = expected {
            assert!(e.offset >= prefix.len());
        }
        for i in 0..=wire.len() {
            let mut ids = vec![];
            assert_eq!(
                run(rows(), &[&wire[..i], &wire[i..]], &mut ids),
                expected,
                "{i}, {suffix:?}"
            );
            assert_eq!(ids, [7]);
        }
    }
}

#[test]
fn truncated_text_is_never_committed_across_eof_probes() {
    for (left, right, valid) in [
        (b"&am".as_slice(), b"p;".as_slice(), true),
        (b"\xe6", b"\xb8\xac", true),
        (b"]]", b">", false),
    ] {
        let mut stream = rows();
        stream.receive(b"<r><skip>").unwrap();
        stream.receive(left).unwrap();
        assert!(matches!(
            stream.finish(),
            Err(E::Xml(Error {
                kind: K::Incomplete,
                ..
            }))
        ));
        stream.receive(right).unwrap();
        stream.receive(b"</skip></r>").unwrap();
        assert_eq!(stream.finish().is_ok(), valid);
    }
}

#[test]
fn policies_and_failed_model_are_sticky() {
    let decoder = Decoder::default();
    assert!(decoder.records::<Row>().build().is_err());
    assert!(decoder.records::<Row>().under(["a:b"]).build().is_err());
    assert!(
        decoder
            .records::<Row>()
            .under(["r"])
            .window_bytes(0)
            .build()
            .is_err()
    );
    for config in [
        Decoder::builder().extensions(ExtensionPolicy::Preserve),
        Decoder::builder().fidelity(Fidelity::Exact),
    ] {
        assert!(matches!(
            config
                .build()
                .unwrap()
                .records::<Row>()
                .under(["r"])
                .build(),
            Err(E::PolicyConflict)
        ));
    }
    let decoder = Decoder::builder()
        .extensions(ExtensionPolicy::Deny)
        .build()
        .unwrap();
    for wire in [
        b"<r><extra/></r>".as_slice(),
        b"<r><Row id='1' extra='x'/></r>",
        b"<r><Row/></r>",
    ] {
        let mut stream = decoder.records::<Row>().under(["r"]).build().unwrap();
        stream.receive(wire).unwrap();
        let e = stream.next_owned().unwrap_err();
        if wire.windows(5).any(|s| s == b"extra") {
            assert_eq!(e.unknown_name(wire), Some("extra"));
        } else {
            assert_eq!(e, E::Missing);
        }
        assert_eq!(stream.finish().unwrap_err(), e);
        assert_eq!(stream.receive(b""), Err(e));
    }
}

#[test]
fn exact_window_full_retry_cancellation_and_oversized_record() {
    let row = b"<Row id='42'/>";
    for size in [row.len(), row.len() - 1] {
        let mut stream = Decoder::default()
            .records::<Row>()
            .under(["r"])
            .window_bytes(size)
            .build()
            .unwrap();
        stream.receive(b"<r>").unwrap();
        assert!(stream.next_owned().unwrap().is_none());
        stream.receive_buffer(100).unwrap().fill(b'x');
        assert!(
            stream
                .receive_buffer(100)
                .unwrap()
                .commit(size + 1)
                .is_err()
        );
        assert!(stream.receive(&[0; 32]).is_err());
        let mut buf = stream.receive_buffer(100).unwrap();
        assert_eq!(buf.len(), size);
        buf.copy_from_slice(&row[..size]);
        buf.commit(size).unwrap();
        if size == row.len() {
            assert_eq!(stream.next_owned().unwrap().unwrap().id, 42);
            stream.receive(b"</r>").unwrap();
            assert_eq!(stream.finish().unwrap().records, 1);
        } else {
            let failure = stream.next_owned().unwrap_err();
            assert_eq!(
                failure,
                E::Xml(Error {
                    kind: K::Limit,
                    offset: 3 + size
                })
            );
            assert_eq!(stream.receive(b">"), Err(failure));
        }
    }
}

#[test]
fn cumulative_limits_and_whitespace_at_capacity() {
    let wire = b"<r><skip/><Row id='1'>ab</Row><Row id='2'/></r> ";
    let limits = Limits {
        bytes: wire.len(),
        elements: 4,
        depth: 2,
        text: 2,
        attributes: 1,
    };
    for (index, budget) in [
        limits,
        Limits {
            bytes: wire.len() - 1,
            ..limits
        },
        Limits { depth: 1, ..limits },
        Limits {
            elements: 3,
            ..limits
        },
        Limits { text: 1, ..limits },
        Limits {
            attributes: 0,
            ..limits
        },
    ]
    .into_iter()
    .enumerate()
    {
        let stream = Decoder::builder()
            .limits(budget)
            .build()
            .unwrap()
            .records::<Row>()
            .under(["r"])
            .window_bytes(32)
            .build()
            .unwrap();
        let result = run(stream, &wire.chunks(1).collect::<Vec<_>>(), &mut vec![]);
        if index == 0 {
            assert_eq!(result, Ok(2));
        } else {
            assert!(
                matches!(result, Err(E::Xml(Error { kind: K::Limit, .. }))),
                "{budget:?} {result:?}"
            );
        }
    }
}

#[test]
fn fallback_retains_inherited_namespaces() {
    #[xml]
    enum Choice {
        Known(u8),
        #[xml(other)]
        Other(RawElement),
    }
    let mut stream = Decoder::default()
        .records::<Choice>()
        .under(["r"])
        .build()
        .unwrap();
    stream
        .receive(br#"<r xmlns:v="urn:vendor"><Known>1</Known><v:new/></r>"#)
        .unwrap();
    assert!(matches!(stream.next_owned(), Ok(Some(Choice::Known(1)))));
    let Some(Choice::Other(raw)) = stream.next_owned().unwrap() else {
        panic!()
    };
    assert_eq!(raw.name(), Name::new("urn:vendor", "new"));
    assert_eq!(stream.finish().unwrap().records, 2);
}

#[test]
fn retained_shadowed_bindings_have_a_separate_budget() {
    let mut stream = Decoder::default()
        .records::<Row>()
        .under(["r", "body", "data"])
        .window_bytes(32)
        .build()
        .unwrap();
    for token in [
        b"<r xmlns:p='1234567890'>".as_slice(),
        b"<body xmlns:p='1234567890'>",
    ] {
        stream.receive(token).unwrap();
        assert!(stream.next_owned().unwrap().is_none());
    }
    stream.receive(b"<data xmlns:p='1234567890'/>").unwrap();
    assert!(matches!(
        stream.next_owned(),
        Err(E::Xml(Error { kind: K::Limit, .. }))
    ));
}

#[test]
fn large_unrelated_siblings_stream_through_a_tiny_window() {
    let mut stream = Decoder::default()
        .records::<Row>()
        .under(["r", "body"])
        .window_bytes(48)
        .build()
        .unwrap();
    let wire = format!(
        "<r><header>{}</header><body><Row id='5'/></body></r>",
        "<body><Row id='1'/></body>".repeat(2000)
    );
    let mut ids = Vec::new();
    for chunk in wire.as_bytes().chunks(16) {
        stream.receive(chunk).unwrap();
        while let Some(row) = stream.next_owned().unwrap() {
            ids.push(row.id);
        }
    }
    assert_eq!(stream.finish().unwrap().bytes, wire.len());
    assert_eq!(ids, [5]);
}

#[test]
fn undrained_from_a_handwritten_model_is_terminal() {
    struct Custom;
    impl xml::XmlElement for Custom {
        fn element_name(&self) -> Name<'_> {
            "Custom".into()
        }
        fn match_name(_: Name<'_>) -> xml::Match {
            xml::Match::Exact
        }
    }
    impl<'a> xml::XmlDecode<'a> for Custom {
        fn xml_decode(_: &mut xml::ElementReader<'a, '_>) -> Result<Self, E> {
            Err(E::Undrained)
        }
    }
    let mut stream = Decoder::default()
        .records::<Custom>()
        .under(["r"])
        .build()
        .unwrap();
    stream.receive(b"<r><Custom/>").unwrap();
    assert!(matches!(stream.next_owned(), Err(E::Undrained)));
    assert_eq!(stream.receive(b"</r>"), Err(E::Undrained));
}

#[test]
fn inherited_namespace_copy_limits_span_detached_records() {
    #[xml]
    enum Choice {
        #[xml(other)]
        Other(RawElement),
    }
    let wire = br#"<r xmlns:v="urn:vendor:wide:namespace"><v:a/><v:b/><v:c/></r>"#;
    let mut stream = Decoder::builder()
        .limits(Limits {
            bytes: wire.len(),
            ..Limits::default()
        })
        .build()
        .unwrap()
        .records::<Choice>()
        .under(["r"])
        .build()
        .unwrap();
    stream.receive(wire).unwrap();
    assert!(matches!(stream.next_owned(), Ok(Some(Choice::Other(_)))));
    assert!(matches!(
        stream.next_owned(),
        Err(E::Xml(Error { kind: K::Limit, .. }))
    ));
}
