//! Incremental output must agree with document encoding at every successful boundary.
#![cfg(feature = "derive")]
use std::io::Write;
use xml::{
    ElementWriter, EncodeError as E, Encoder, Error, ErrorKind as K, Match, Name, QName,
    XmlElement, XmlEncode, xml,
};

#[xml]
#[derive(Debug, PartialEq)]
struct Row {
    #[xml(text)]
    text: String,
}

fn row(text: &str) -> Row {
    Row { text: text.into() }
}

#[test]
fn configuration_empty_documents_and_sealing() {
    let encoder = Encoder::new();
    assert!(matches!(
        encoder.records::<Row>().build(),
        Err(E::InvalidValue)
    ));
    assert!(matches!(
        encoder
            .records::<Row>()
            .under(["r"])
            .window_bytes(0)
            .build(),
        Err(E::InvalidValue)
    ));
    assert!(matches!(
        encoder.records::<Row>().under(["bad:tag"]).build(),
        Err(E::Xml(Error { kind: K::Name, .. }))
    ));
    for (expand, expected) in [
        (false, "<r>\n  <items count=\"0\"/>\n</r>"),
        (true, "<r>\n  <items count=\"0\"></items>\n</r>"),
    ] {
        let mut rows = Encoder::new()
            .indent(2)
            .expand_empty(expand)
            .records::<Row>()
            .under(["r", "items"])
            .build()
            .unwrap();
        rows.attribute("count", &0u32).unwrap();
        assert!(matches!(
            rows.attribute("count", &1u32),
            Err(E::Xml(Error {
                kind: K::Duplicate,
                ..
            }))
        ));
        let mut out = b"prefix".to_vec();
        rows.finish_into(&mut out).unwrap();
        let err = E::Xml(Error {
            kind: K::State,
            offset: expected.len(),
        });
        assert_eq!(rows.attribute("late", &1u32), Err(err));
        assert_eq!(rows.encode_into(&row("ignored"), &mut out), Err(err));
        assert_eq!(rows.finish_into(&mut out), Err(err));
        assert_eq!(out, format!("prefix{expected}").as_bytes());
        assert_eq!((rows.records(), rows.bytes()), (0, expected.len()));
    }
}

#[test]
fn exact_escape_and_metadata_limits_restore_the_pending_opener() {
    let mut rows = Encoder::new()
        .records::<Row>()
        .under(["r"])
        .window_bytes(16)
        .build()
        .unwrap();
    let mut out = vec![0xf0];
    assert_eq!(rows.attribute("x", "&&"), Err(E::InsufficientCapacity));
    assert_eq!(
        rows.encode_into(&row("&a"), &mut out),
        Err(E::InsufficientCapacity)
    );
    assert_eq!(out, [0xf0]);
    assert_eq!((rows.records(), rows.bytes()), (0, 0));
    rows.attribute("x", "12345678").unwrap();
    rows.encode_into(&row("&"), &mut out).unwrap();
    assert_eq!(&out[1..], br#"<r x="12345678"><Row>&amp;</Row>"#);
    assert_eq!(rows.bytes(), 32);
    assert!(rows.attribute("late", &42u32).is_err());
    rows.finish_into(&mut out).unwrap();
    assert_eq!(rows.bytes(), 36);
}

#[test]
fn closing_and_empty_budgets_are_independent() {
    let mut out = Vec::new();
    let mut rows = Encoder::new()
        .records::<Row>()
        .under(["longname"])
        .window_bytes(10)
        .build()
        .unwrap();
    assert_eq!(
        rows.encode_into(&row(""), &mut out),
        Err(E::InsufficientCapacity)
    );
    assert_eq!(out, b"");
    let mut rows = Encoder::new()
        .records::<Row>()
        .under(["longname"])
        .window_bytes(11)
        .build()
        .unwrap();
    rows.finish_into(&mut out).unwrap();
    assert_eq!(out, b"<longname/>");
    let mut rows = Encoder::new()
        .expand_empty(true)
        .records::<Row>()
        .under(["longname"])
        .window_bytes(12)
        .build()
        .unwrap();
    out.clear();
    assert_eq!(rows.finish_into(&mut out), Err(E::InsufficientCapacity));
    assert_eq!(out, b"");
    rows.encode_into(&row("x"), &mut out).unwrap();
    rows.finish_into(&mut out).unwrap();
    assert_eq!(out, b"<longname><Row>x</Row></longname>");
}

#[test]
fn declaration_and_nested_indentation_are_charged_exactly() {
    #[xml]
    struct Nested {
        child: String,
    }
    let value = Nested { child: "x".into() };
    let expected = "\n  <Nested>\n    <child>x</child>\n  </Nested>";
    for limit in [expected.len() - 1, expected.len()] {
        let mut rows = Encoder::new()
            .indent(2)
            .records::<Nested>()
            .under(["r"])
            .window_bytes(limit)
            .build()
            .unwrap();
        let mut out = Vec::new();
        let result = rows.encode_into(&value, &mut out);
        if limit < expected.len() {
            assert_eq!(result, Err(E::InsufficientCapacity));
            assert_eq!(out, b"");
        } else {
            result.unwrap();
            assert_eq!(out, format!("<r>{expected}").as_bytes());
        }
    }
    let header = br#"<?xml version="1.0" encoding="UTF-8"?><r>"#;
    let config = Encoder::new().declaration(true);
    assert!(matches!(
        config
            .records::<Row>()
            .under(["r"])
            .window_bytes(header.len() - 1)
            .build(),
        Err(E::InsufficientCapacity)
    ));
    let mut rows = config
        .records::<Row>()
        .under(["r"])
        .window_bytes(header.len())
        .build()
        .unwrap();
    let mut out = Vec::new();
    rows.encode_into(&row("a"), &mut out).unwrap();
    assert!(out.starts_with(header));
}

struct Custom(bool);
impl XmlElement for Custom {
    fn element_name(&self) -> Name<'_> {
        Name::new("urn:row", "Record")
    }
    fn match_name(_: Name<'_>) -> Match {
        Match::Exact
    }
}
impl XmlEncode for Custom {
    fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), E> {
        e.attribute("device", &QName::new("urn:devices", "Camera").unwrap())?;
        e.value(("urn:other", "Vendor"), "測 & 📡")?;
        if self.0 {
            return Err(E::Validation("late failure"));
        }
        e.text("mixed")?;
        e.value(("urn:row", "Count"), &1u32)
    }
}

#[test]
fn first_and_later_model_errors_restore_namespace_and_layout_state() {
    let make = || {
        Encoder::new()
            .indent(2)
            .records::<Custom>()
            .under([("urn:batch", "Batch")])
            .build()
            .unwrap()
    };
    let mut rows = make();
    let mut out = b"transport".to_vec();
    rows.attribute("a", "existing").unwrap();
    assert_eq!(
        rows.encode_into(&Custom(true), &mut out),
        Err(E::Validation("late failure"))
    );
    assert_eq!(out, b"transport");
    assert!(rows.attribute("a", "duplicate").is_err());
    rows.attribute("count", &2u32).unwrap();
    rows.encode_into(&Custom(false), &mut out).unwrap();
    let first = out.clone();
    assert_eq!(
        rows.encode_into(&Custom(true), &mut out),
        Err(E::Validation("late failure"))
    );
    assert_eq!(out, first);
    assert_eq!(rows.records(), 1);
    rows.encode_into(&Custom(false), &mut out).unwrap();
    rows.finish_into(&mut out).unwrap();
    let mut clean = make();
    clean.attribute("a", "existing").unwrap();
    clean.attribute("count", &2u32).unwrap();
    let mut bytes = Vec::new();
    for _ in 0..2 {
        clean.encode_into(&Custom(false), &mut bytes).unwrap();
    }
    clean.finish_into(&mut bytes).unwrap();
    assert_eq!(&out[9..], bytes);
    xml::Document::parse(&bytes).unwrap();
}

#[test]
fn protocol_override_keeps_xml_checks_and_absolute_error_positions() {
    #[xml(validate=check)]
    struct Checked {
        name: String,
    }
    fn check(value: &Checked) -> Result<(), &'static str> {
        if value.name == "bad" {
            Err("bad name")
        } else {
            Ok(())
        }
    }
    let mut out = Vec::new();
    let mut rows = Encoder::new()
        .records::<Checked>()
        .under(["r"])
        .build()
        .unwrap();
    let bad = Checked { name: "bad".into() };
    assert_eq!(
        rows.encode_into(&bad, &mut out),
        Err(E::Validation("bad name"))
    );
    let mut rows = Encoder::new()
        .as_specified()
        .records::<Checked>()
        .under(["r"])
        .build()
        .unwrap();
    rows.encode_into(&bad, &mut out).unwrap();
    let offset = out.len() + b"<Checked><name".len();
    out.clear();
    let result = rows.encode_into(&Checked { name: "\0".into() }, &mut out);
    assert_eq!(
        result,
        Err(E::Xml(Error {
            kind: K::Character,
            offset
        }))
    );
    assert_eq!(out, b"");
    rows.finish_into(&mut out).unwrap();
    assert_eq!(out, b"</r>");
}

#[test]
fn swallowed_attribute_failure_cannot_publish_incomplete_markup() {
    struct IgnoresError;
    impl XmlElement for IgnoresError {
        fn element_name(&self) -> Name<'_> {
            "Row".into()
        }
        fn match_name(_: Name<'_>) -> Match {
            Match::Exact
        }
    }
    impl XmlEncode for IgnoresError {
        fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), E> {
            let _ = e.attribute("id", &"x".repeat(100));
            let _ = e.attribute("code", &QName::new("urn:q", "v").unwrap());
            Ok(())
        }
    }
    let mut rows = Encoder::new()
        .records::<IgnoresError>()
        .under(["r"])
        .window_bytes(16)
        .build()
        .unwrap();
    let mut out = b"before".to_vec();
    assert_eq!(
        rows.encode_into(&IgnoresError, &mut out),
        Err(E::InsufficientCapacity)
    );
    assert_eq!(out, b"before");
    rows.finish_into(&mut out).unwrap();
    assert_eq!(out, b"before<r/>");
}

#[test]
fn preserved_spelling_can_fit_when_the_generated_prefix_cannot() {
    #[xml(ns = "urn:x")]
    struct Item;
    let config = Encoder::new().prefix("urn:x", &"p".repeat(128)).unwrap();
    let decoder = Item::decoder()
        .extensions(xml::ExtensionPolicy::Preserve)
        .fidelity(xml::Fidelity::Preserved)
        .build()
        .unwrap();
    let raw = br#"<p:Item xmlns:p="urn:x"><p:extra/></p:Item>"#;
    let small = decoder.capture_exact(raw).unwrap();
    let wire = format!(
        "<p:Item xmlns:p='urn:x'><p:extra>{}</p:extra></p:Item>",
        "a".repeat(200_000)
    );
    let large = decoder.capture_exact(wire.as_bytes()).unwrap();
    let mut rows = config
        .records()
        .under(["r"])
        .window_bytes(raw.len())
        .build()
        .unwrap();
    let mut out = Vec::new();
    assert_eq!(
        rows.encode_into(&large, &mut out),
        Err(E::InsufficientCapacity)
    );
    rows.encode_into(&small, &mut out).unwrap();
    let exact = Item::decoder()
        .fidelity(xml::Fidelity::Exact)
        .capture_exact(raw)
        .unwrap();
    assert_eq!(rows.encode_into(&exact, &mut out), Err(E::ExactEmbedding));
    rows.finish_into(&mut out).unwrap();
    assert_eq!(out, [b"<r>".as_slice(), raw, b"</r>"].concat());
}

#[test]
fn borrowed_records_and_partial_writes_use_only_the_unsent_suffix() {
    #[xml]
    struct Label<'a> {
        #[xml(text)]
        value: &'a str,
    }
    let source = String::from("測定器 & 📡|A<B");
    let mut rows = Encoder::new()
        .records::<Label>()
        .under(["labels"])
        .build()
        .unwrap();
    let mut chunks = Vec::new();
    for value in source.split('|') {
        let mut pending = Vec::new();
        rows.encode_into(&Label { value }, &mut pending).unwrap();
        chunks.push(pending);
    }
    let mut tail = Vec::new();
    rows.finish_into(&mut tail).unwrap();
    chunks.push(tail);
    let expected =
        "<labels><Label>測定器 &amp; 📡</Label><Label>A&lt;B</Label></labels>".as_bytes();
    assert_eq!(rows.bytes(), expected.len());
    assert_eq!(rows.records(), 2);
    drop(rows);

    // An arbitrarily short first write can end in the middle of UTF-8,
    // an escape, a record or the trailer. Resume from its reported count.
    for split in 0..=expected.len() {
        let mut wire = vec![0; expected.len()];
        let mut sent = 0;
        for chunk in &chunks {
            let mut remaining = chunk.as_slice();
            if sent < split {
                let n = (&mut wire[sent..split]).write(remaining).unwrap();
                sent += n;
                remaining = &remaining[n..];
            }
            if !remaining.is_empty() {
                assert_eq!(&wire[..sent], &expected[..sent]);
                (&mut wire[sent..]).write_all(remaining).unwrap();
                sent += remaining.len();
            }
        }
        assert_eq!(wire, expected);
    }
}

#[test]
fn typed_container_attributes_survive_retry_and_prefix_shadowing() {
    let mut rows = Encoder::new()
        .root_prefix("urn:outer", "t")
        .unwrap()
        .records::<Row>()
        .under([("urn:outer", "Envelope"), ("urn:inner", "Items")])
        .window_bytes(256)
        .build()
        .unwrap();
    let mut out = Vec::new();
    let big = QName::new(&"u".repeat(512), "TooLarge").unwrap();
    assert_eq!(rows.attribute("kind", &big), Err(E::InsufficientCapacity));
    let kind = QName::new("urn:kind", "Camera").unwrap();
    rows.attribute("kind", &kind).unwrap();
    rows.attribute(("urn:outer", "count"), &1u32).unwrap();
    rows.encode_into(&row("first"), &mut out).unwrap();
    rows.finish_into(&mut out).unwrap();
    let mut decoder = xml::Decoder::default()
        .records::<Row>()
        .under([("urn:outer", "Envelope"), ("urn:inner", "Items")])
        .build()
        .unwrap();
    decoder.receive(&out).unwrap();
    assert_eq!(decoder.next_owned().unwrap(), Some(row("first")));
    let summary = decoder.finish().unwrap();
    assert_eq!(summary.attribute::<QName>("kind").unwrap(), kind);
    assert_eq!(summary.attribute::<u32>(("urn:outer", "count")), Ok(1));
}

#[test]
fn cdata_expansion_is_bounded_before_rendering_and_reusable_after_error() {
    #[xml]
    struct Data {
        #[xml(cdata)]
        body: String,
    }
    let data = Data {
        body: "left]]>right\r測".into(),
    };
    let expected = data.to_bytes().unwrap();
    for limit in [expected.len() - 1, expected.len()] {
        let mut rows = Encoder::new()
            .records::<Data>()
            .under(["r"])
            .window_bytes(limit)
            .build()
            .unwrap();
        let mut out = Vec::new();
        let oversized = Data {
            body: "\r".repeat(100_000),
        };
        assert_eq!(
            rows.encode_into(&oversized, &mut out),
            Err(E::InsufficientCapacity)
        );
        assert_eq!(out, b"");
        let result = rows.encode_into(&data, &mut out);
        if limit == expected.len() {
            result.unwrap();
            assert_eq!(&out[3..], expected);
        } else {
            assert_eq!(result, Err(E::InsufficientCapacity));
            assert_eq!(out, b"");
        }
    }
}

#[test]
fn cancelling_before_finish_never_writes_an_implicit_suffix() {
    let mut out = Vec::new();
    {
        let mut rows = Encoder::new()
            .records::<Row>()
            .under(["r"])
            .build()
            .unwrap();
        rows.encode_into(&row("A"), &mut out).unwrap();
    }
    assert_eq!(out, b"<r><Row>A</Row>");
    let mut stream = xml::Decoder::default()
        .records::<Row>()
        .under(["r"])
        .build()
        .unwrap();
    stream.receive(&out).unwrap();
    assert_eq!(stream.next_owned().unwrap(), Some(row("A")));
    assert!(matches!(
        stream.finish(),
        Err(xml::DecodeError::Xml(Error {
            kind: K::Incomplete,
            ..
        }))
    ));
}

struct Section(&'static str);

impl XmlElement for Section {
    fn element_name(&self) -> Name<'_> {
        "Section".into()
    }
    fn match_name(_: Name<'_>) -> Match {
        Match::Exact
    }
}

impl XmlEncode for Section {
    fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), E> {
        e.attribute("id", &7u8)?;
        e.value(self.0, "a")?;
        e.value("Title", "b")?;
        if self.0 == "Inline" {
            e.text(" tail")?;
        }
        Ok(())
    }
}

#[test]
fn invalid_nested_name_after_attributes_rolls_back_the_sealed_parent() {
    let mut rows = Encoder::new()
        .records::<Section>()
        .under(["r"])
        .build()
        .unwrap();
    let mut out = Vec::new();
    for _ in 0..2 {
        let before = out.clone();
        let error = rows
            .encode_into(&Section("bad:name"), &mut out)
            .unwrap_err();
        assert_eq!(
            error,
            E::Xml(Error {
                kind: K::Name,
                offset: before.len().max(b"<r>".len()) + br#"<Section id="7">"#.len()
            })
        );
        assert_eq!(out, before);
        rows.encode_into(&Section("Item"), &mut out).unwrap();
    }
    rows.finish_into(&mut out).unwrap();
    assert_eq!(out, br#"<r><Section id="7"><Item>a</Item><Title>b</Title></Section><Section id="7"><Item>a</Item><Title>b</Title></Section></r>"#);
}

#[test]
fn alternating_mixed_and_element_only_rows_keep_indentation_local() {
    let mut rows = Encoder::new()
        .indent(2)
        .records::<Section>()
        .under(["r"])
        .build()
        .unwrap();
    let mut out = Vec::new();
    for name in ["Item", "Inline", "Item"] {
        rows.encode_into(&Section(name), &mut out).unwrap();
    }
    rows.finish_into(&mut out).unwrap();
    assert_eq!(
        out,
        br#"<r>
  <Section id="7">
    <Item>a</Item>
    <Title>b</Title>
  </Section>
  <Section id="7"><Inline>a</Inline><Title>b</Title> tail</Section>
  <Section id="7">
    <Item>a</Item>
    <Title>b</Title>
  </Section>
</r>"#
    );
}
