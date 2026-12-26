//! Document-wide retention and per-owner policies.
#![cfg(feature = "derive")]
use xml::{
    Config, DecodeError, Decoder, EncodeError, ExtensionKind, ExtensionPolicy as Policy, Fidelity,
    Name, Writer, xml,
};

const SERVICE: Config = Config::new().extensions(Policy::Preserve);

#[xml(config=SERVICE)]
#[derive(Debug)]
struct Reply<'a> {
    item: Vec<Item<'a>>,
}

#[xml]
#[derive(Debug)]
struct Item<'a> {
    #[xml(attribute)]
    id: u32,

    label: &'a str,
}

const INPUT:&[u8]=br#"<Reply xmlns:v="urn:v"><item id='01' v:flag='a'><v:a x="1"/><label>A</label></item><item v:flag='b' id='2'><label>B</label><v:b xmlns:v="urn:other"><v:c/></v:b></item></Reply>"#;

#[test]
fn nested_owners_and_bindings() {
    assert!(matches!(
        Reply::decode_exact(INPUT),
        Err(DecodeError::PolicyConflict)
    ));
    let reply = Reply::capture_exact(INPUT).unwrap();
    assert_eq!(reply.item[1].label, "B");
    assert_eq!(reply.fidelity(), Fidelity::Semantic);
    assert_eq!(reply.as_bytes(), Err(EncodeError::Unavailable));
    let e = reply.extensions();
    assert_eq!(e.len(), 4);
    assert_eq!(e[0].kind, ExtensionKind::Attribute);
    assert_eq!(e[0].name(), Name::new("urn:v", "flag"));
    assert_eq!(e[0].position, 1);
    assert_eq!(e[1].kind, ExtensionKind::Element);
    assert_eq!(e[1].position, 0);
    assert_eq!(e[1].owner[1].position, 0);
    assert_eq!(e[2].owner[1].position, 1);
    assert_eq!(e[3].namespace("v"), Some("urn:other"));
    assert_eq!(e[3].position, 1);
    assert_eq!(e[3].raw, r#"<v:b xmlns:v="urn:other"><v:c/></v:b>"#);
    let bytes = reply.to_bytes().unwrap();
    assert!(reply.to_xml().unwrap().contains("id=\"1\""));
    let again = Reply::capture_exact(&bytes).unwrap();
    assert_eq!(again.extensions().len(), 4);
    assert_eq!(again.extensions()[1].namespace("v"), Some("urn:v"));
    assert_eq!(again.extensions()[3].owner[1].position, 1);
    assert!(!reply.into_inner().to_xml().unwrap().contains("flag"));
}

#[test]
fn typed_and_reusable_overrides() {
    let decoder = Decoder::builder()
        .config(SERVICE)
        .extensions(Policy::Ignore)
        .max_depth(8)
        .build()
        .unwrap();
    for _ in 0..2 {
        assert_eq!(decoder.decode_exact::<Reply>(INPUT).unwrap().item.len(), 2);
        assert!(
            decoder
                .capture_exact::<Reply>(INPUT)
                .unwrap()
                .extensions()
                .is_empty()
        );
    }
    let err = Reply::decoder()
        .extensions(Policy::Deny)
        .decode_exact(INPUT)
        .unwrap_err();
    assert_eq!(err.unknown_name(INPUT), Some("v:a"));
    let err = Reply::decoder()
        .extensions(Policy::Ignore)
        .unknown_attributes(Policy::Deny)
        .decode_exact(INPUT)
        .unwrap_err();
    assert_eq!(err.unknown_name(INPUT), Some("v:flag"));
    let reply = Reply::decoder()
        .unknown_elements(Policy::Ignore)
        .capture_exact(INPUT)
        .unwrap();
    assert_eq!(reply.extensions().len(), 2);
    assert!(!reply.to_xml().unwrap().contains("v:a"));
}

#[xml(ns="urn:s", fidelity=Fidelity::Preserved, unknown_elements=Policy::Preserve)]
struct Reading {
    #[xml(attribute)]
    id: u8,

    a: u8,
    b: String,
}

#[test]
fn preserved_spelling_order_and_ignored_content() {
    let input=br#"<s:Reading xmlns:s="urn:s" id='001' trash="drop"><s:b><![CDATA[a&b]]></s:b><foreign/><s:a>&#x32;</s:a></s:Reading>"#;
    let r = Reading::capture_exact(input).unwrap();
    assert_eq!(r.fidelity(), Fidelity::Preserved);
    assert_eq!(r.a, 2);
    assert_eq!(r.b, "a&b");
    assert_eq!(r.extensions().len(), 1);
    assert_eq!(
        r.to_xml().unwrap(),
        r#"<s:Reading xmlns:s="urn:s" id='001'><s:b><![CDATA[a&b]]></s:b><foreign/><s:a>&#x32;</s:a></s:Reading>"#
    );
    let semantic = Reading::decoder()
        .fidelity(Fidelity::Semantic)
        .extensions(Policy::Ignore)
        .decode_exact(input)
        .unwrap();
    assert_eq!(semantic.id, 1);
}

#[xml(fidelity=Fidelity::Exact)]
struct Exact;

#[xml]
struct Parent {
    child: Option<Exact>,
}

#[test]
fn exact_is_document_wide_and_immutable() {
    let input=b"\xef\xbb\xbf<?xml version='1.0'?>\n<Parent><child garbage='1'><ignore/></child></Parent><!--tail-->";
    assert!(Parent::decode_exact(b"<Parent/>").is_ok());
    assert!(matches!(
        Parent::decode_exact(input),
        Err(DecodeError::PolicyConflict)
    ));
    let p = Parent::capture_exact(input).unwrap();
    assert!(p.extensions().is_empty());
    assert_eq!(p.as_bytes().unwrap(), input);
    assert_eq!(xml::to_vec(&p).unwrap(), input);
    assert_eq!(p.to_bytes().unwrap(), input);
    assert_eq!(p.to_xml().unwrap().as_bytes(), input);
    let mut bytes = vec![9];
    p.encode_into(&mut bytes).unwrap();
    assert_eq!(&bytes[1..], input);
    let mut small = [7; 8];
    assert_eq!(
        p.encode_slice(&mut small),
        Err(EncodeError::InsufficientCapacity)
    );
    assert_eq!(small, [7; 8]);
    let mut out = Vec::new();
    let mut w = Writer::new(&mut out);
    w.start("outer").unwrap();
    assert_eq!(w.element("Parent", &p), Err(EncodeError::ExactEmbedding));
    assert!(
        Parent::decoder()
            .fidelity(Fidelity::Semantic)
            .decode_exact(input)
            .is_ok()
    );
    assert!(
        Parent::decoder()
            .extensions(Policy::Deny)
            .capture_exact(input)
            .is_err()
    );
}

#[xml(extensions=Policy::Deny)]
struct Strict {
    #[xml(flatten)]
    meta: Meta,

    children: Vec<Local>,
}

#[xml]
struct Meta {
    #[xml(attribute)]
    id: u16,
}

#[xml(unknown_attributes=Policy::Preserve,unknown_elements=Policy::Ignore)]
struct Local;

#[test]
fn flat_claims_and_local_overrides() {
    let input = b"<Strict id='2'><children a='3'><drop/></children></Strict>";
    let s = Strict::capture_exact(input).unwrap();
    assert_eq!(s.meta.id, 2);
    assert_eq!(s.extensions().len(), 1);
    assert_eq!(s.extensions()[0].raw, "a='3'");
    assert!(!s.to_xml().unwrap().contains("drop"));
    assert!(Strict::capture_exact(b"<Strict id='1' x='2'/>").is_err());
    assert!(Strict::capture_exact(b"<Strict id='1'><extra/></Strict>").is_err());
}

#[test]
fn limits_and_validation_apply_to_ignored_or_retained_content() {
    for policy in [Policy::Ignore, Policy::Preserve] {
        let decoder = Decoder::builder()
            .extensions(policy)
            .max_depth(2)
            .build()
            .unwrap();
        for bad in [
            "<Reply><u><deep/></u></Reply>",
            "<Reply><u></Reply>",
            "<Reply><u>&bad;</u></Reply>",
            "<Reply/><extra/>",
            "<Reply><bad:tag/></Reply>",
            "<Reply><u>",
        ] {
            assert!(
                decoder.capture_exact::<Reply>(bad.as_bytes()).is_err(),
                "{bad}"
            );
        }
    }
    assert!(Decoder::builder().max_depth(0).build().is_err());
}

#[xml(fidelity=Fidelity::Exact)]
struct Header {
    #[xml(attribute)]
    version: u8,
}

#[xml]
struct Shared {
    #[xml(flatten)]
    header: Header,
}

#[test]
fn flat_retention_is_checked_even_without_children() {
    let input = b"<Shared version='01'/>";
    assert!(matches!(
        Shared::decode_exact(input),
        Err(DecodeError::PolicyConflict)
    ));
    assert_eq!(
        Shared::capture_exact(input).unwrap().as_bytes().unwrap(),
        input
    );
    assert_eq!(
        Shared::decoder()
            .fidelity(Fidelity::Semantic)
            .decode_exact(input)
            .unwrap()
            .header
            .version,
        1
    );
}

#[xml(extensions=Policy::Preserve)]
struct Rename {
    #[xr(name = "in")]
    #[xw(name = "out")]
    value: u8,
}
#[test]
fn output_collision_is_not_silently_duplicated() {
    let r = Rename::capture_exact(b"<Rename><out/><in>1</in></Rename>").unwrap();
    assert_eq!(r.to_bytes(), Err(EncodeError::UnmatchedOwner));
}

#[xml(extensions=Policy::Preserve)]
struct Envelope {
    #[xml(wrapped)]
    body: Action,

    #[xml(wrapped, item = "Number", max = 1)]
    ports: Vec<u16>,
}
#[xml]
enum Action {
    Ping,
    Reset,
}

#[test]
fn nested_wrappers_and_detached_extensions() {
    let input=br#"<Envelope xmlns:v="urn:vendor"><body><v:before/><Ping/><after/></body><ports><Number>2</Number><v:extra xmlns:v="other"/></ports></Envelope>"#;
    let e = Envelope::capture_exact(input).unwrap();
    assert_eq!(e.ports, [2]);
    assert_eq!(e.extensions().len(), 3);
    assert_eq!(
        e.extensions()[0].element_xml().unwrap(),
        r#"<v:before xmlns:v="urn:vendor"/>"#
    );
    assert_eq!(
        e.extensions()[2].element_xml().unwrap(),
        r#"<v:extra xmlns:v="other"/>"#
    );
    assert_eq!(e.to_bytes().unwrap(), input);
    assert!(Envelope::capture_exact(b"<Envelope><body><Ping/><Reset/></body></Envelope>").is_err());
}

#[test]
fn index_budget_is_document_wide() {
    let input = b"<Reply flag='1'><extra/></Reply>";
    let decoder = Decoder::builder().max_extensions(1).build().unwrap();
    assert!(matches!(
        decoder.capture_exact::<Reply>(input),
        Err(DecodeError::Xml(xml::Error {
            kind: xml::ErrorKind::Limit,
            ..
        }))
    ));
    assert_eq!(
        Reply::decoder()
            .max_extensions(2)
            .capture_exact(input)
            .unwrap()
            .extensions()
            .len(),
        2
    );
    assert!(
        Reply::decoder()
            .extensions(Policy::Ignore)
            .max_extensions(0)
            .capture_exact(input)
            .is_ok()
    );
}

#[xml(fidelity=Fidelity::Preserved)]
struct Direction {
    #[xml(read_only)]
    secret: u8,

    #[xml(write_only, default = 2)]
    generated: u8,
}
#[test]
fn preserved_follows_output_mapping() {
    let input = b"<Direction><secret>7</secret><extra/></Direction>";
    let d = Direction::capture_exact(input).unwrap();
    assert_eq!(d.secret, 7);
    let encoded = d.to_xml().unwrap();
    assert!(!encoded.contains("secret"));
    assert!(!encoded.contains("extra"));
    assert!(encoded.contains(">2</generated>"));
}

#[test]
fn captured_buffers_preserve_spelling_and_write_only_the_document() {
    let input =
        b"\xef\xbb\xbf<Reply>\r\n<item id='001'><label>meter</label></item></Reply><!--end-->";
    for fidelity in [Fidelity::Exact, Fidelity::Preserved, Fidelity::Semantic] {
        let decoder = Reply::decoder().fidelity(fidelity).build().unwrap();
        let reply = decoder.capture_exact(input).unwrap();
        let expected = xml::to_vec(&reply).unwrap();
        if fidelity == Fidelity::Exact {
            assert_eq!(expected, input);
        }
        assert_eq!(reply.to_bytes().unwrap(), expected);
        assert_eq!(xml::XmlEncode::to_bytes(&reply).unwrap(), expected);
        let mut buffer = Vec::with_capacity(expected.len() + 1);
        buffer.push(0xff);
        let ptr = buffer.as_ptr();
        reply.encode_into(&mut buffer).unwrap();
        assert_eq!(buffer.as_ptr(), ptr);
        assert_eq!(buffer[0], 0xff);
        assert_eq!(&buffer[1..], expected);
        buffer.fill(0xab);
        let short = &mut buffer[..expected.len() - 1];
        assert_eq!(
            xml::XmlEncode::encode_slice(&reply, short),
            Err(EncodeError::InsufficientCapacity)
        );
        assert!(buffer.iter().all(|&b| b == 0xab));
        assert_eq!(reply.encode_slice(&mut buffer).unwrap(), expected.len());
        assert_eq!(&buffer[..expected.len()], expected);
        assert_eq!(buffer[expected.len()], 0xab);
    }
}

#[test]
fn exact_reusable_encoder_and_semantic_embedding() {
    let d = Decoder::builder()
        .config(SERVICE)
        .fidelity(Fidelity::Exact)
        .build()
        .unwrap();
    let r = d.capture_exact::<Reply>(INPUT).unwrap();
    assert_eq!(r.extensions().len(), 4);
    let mut bytes = [0; INPUT.len()];
    assert_eq!(r.encode_slice(&mut bytes).unwrap(), INPUT.len());
    assert_eq!(bytes, INPUT);
    let mut out = Vec::new();
    let mut w = Writer::new(&mut out);
    r.encode(&mut w).unwrap();
    assert!(r.encode(&mut w).is_err());
    w.finish().unwrap();
    assert_eq!(out, INPUT);
    let mut embedded = Vec::new();
    let mut writer = Writer::new(&mut embedded);
    writer.start("Body").unwrap();
    writer
        .element("Reply", &Reply::capture_exact(INPUT).unwrap())
        .unwrap();
    writer.end().unwrap();
    writer.finish().unwrap();
    assert!(String::from_utf8(embedded).unwrap().contains("v:flag='b'"));
}

#[xml(extensions=Policy::Preserve)]
struct Attributes {
    #[xml(attribute, ns = "urn:new", write_only, default = 3)]
    count: u32,
}

#[test]
fn new_attribute_does_not_shadow_retained_prefix() {
    let input = br#"<Attributes xmlns:a1="urn:old" a1:x="1"><a1:child/></Attributes>"#;
    let r = Attributes::capture_exact(input).unwrap();
    let output = r.to_bytes().unwrap();
    let mut reader = xml::Reader::new(&output);
    let Some(xml::Event::Start(start)) = reader.next_event().unwrap() else {
        panic!()
    };
    assert_eq!(start.attribute(("urn:new", "count")), Some("3"));
    assert_eq!(start.attribute(("urn:old", "x")), Some("1"));
    let Some(xml::Event::Start(child)) = reader.next_event().unwrap() else {
        panic!()
    };
    assert_eq!(child.name(), Name::new("urn:old", "child"));
}

#[test]
fn replay_expands_empty_children_and_keeps_source_prefixes() {
    let input = br#"<s:Reading xmlns:s="urn:s" id='001'><s:b/><vendor/><s:a>02</s:a></s:Reading>"#;
    let reading = Reading::capture_exact(input).unwrap();
    assert_eq!(reading.to_bytes().unwrap(), input);
    let encoder = xml::Encoder::new()
        .prefix("urn:s", "different")
        .unwrap()
        .expand_empty(true)
        .declaration(true);
    let output = encoder.to_xml(&reading).unwrap();
    assert_eq!(output.matches("<?xml").count(), 1);
    assert!(output.ends_with(
        r#"<s:Reading xmlns:s="urn:s" id='001'><s:b></s:b><vendor/><s:a>02</s:a></s:Reading>"#
    ));
}

#[test]
fn captured_extensions_distinguish_absent_and_reset_default_namespaces() {
    let absent = Reply::capture_exact(b"<Reply><vendor/></Reply>").unwrap();
    assert_eq!(absent.extensions()[0].namespace(""), None);

    let input = br#"<Reply xmlns=""><item id="1"><label>x</label><vendor/></item></Reply>"#;
    let reply = Reply::capture_exact(input).unwrap();
    let vendor = &reply.extensions()[0];
    assert_eq!(vendor.namespace(""), Some(""));
    assert_eq!(
        vendor.element_xml().as_deref(),
        Some(r#"<vendor xmlns=""/>"#)
    );
    let encoded = reply.to_bytes().unwrap();
    let again = Reply::capture_exact(&encoded).unwrap();
    assert_eq!(again.extensions()[0].namespace(""), Some(""));
}

#[test]
fn replay_matches_repeated_children_by_expanded_name_across_threshold() {
    #[xml(fidelity=Fidelity::Preserved, extensions=Policy::Preserve)]
    struct List {
        #[xml(ns = "urn:a", name = "item")]
        a: Vec<u8>,

        #[xml(ns = "urn:b", name = "item")]
        b: u8,
    }

    for count in [7, 8, 9, 16] {
        let input = format!(
            r#"<List xmlns:a="urn:a" xmlns:b="urn:b"><b:item>09</b:item><a:item>01</a:item><extra/>{}<a:item>03</a:item></List>"#,
            "<a:item>002</a:item>".repeat(count - 4)
        );
        let value = List::capture_exact(input.as_bytes()).unwrap();
        assert_eq!(value.a.len(), count - 2);
        assert_eq!(value.to_xml().unwrap(), input);
    }
}

#[test]
fn replay_indexes_only_the_remaining_occurrences_after_a_namespace_change() {
    #[xml(fidelity=Fidelity::Preserved)]
    struct List {
        #[xml(ns = "urn:a", name = "item")]
        a: Vec<u8>,

        #[xml(ns = "urn:b", name = "item")]
        b: Vec<u8>,
    }

    let input = format!(
        r#"<List xmlns:a="urn:a" xmlns:b="urn:b" xmlns:c="urn:a">{}<b:item>04</b:item><c:item>002</c:item><b:item>05</b:item><a:item>&#51;</a:item></List>"#,
        "<a:item>01</a:item>".repeat(9)
    );
    let captured = List::capture_exact(input.as_bytes()).unwrap();
    assert_eq!(captured.a, [1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 3]);
    assert_eq!(captured.b, [4, 5]);
    assert_eq!(captured.to_xml().unwrap(), input);
}

#[test]
fn replay_rejects_reserved_names_and_missing_owners_across_threshold() {
    #[xml(extensions=Policy::Preserve)]
    struct ParentRecord {
        #[xml(read_only)]
        child: ChildRecord,
    }
    #[xml]
    struct ChildRecord;

    for count in [8, 9] {
        let extra = "<extra/>".repeat(count - 2);
        let input = format!("<Rename><in>1</in>{extra}<out/></Rename>");
        let value = Rename::capture_exact(input.as_bytes()).unwrap();
        assert_eq!(value.to_bytes(), Err(EncodeError::UnmatchedOwner));

        let input = format!("<ParentRecord>{extra}<other/><child><vendor/></child></ParentRecord>");
        let value = ParentRecord::capture_exact(input.as_bytes()).unwrap();
        let _ = &value.child;
        assert_eq!(value.to_bytes(), Err(EncodeError::UnmatchedOwner));
    }
}

#[test]
fn sibling_extensions_keep_local_bindings_and_validated_lexical_text() {
    let input = br#"<Reply xmlns:v="outer"><a xmlns:v="one">a&amp;b</a><b xmlns:v="one">c&#13;d</b><c xmlns:v="two">e</c><d>f</d></Reply>"#;
    let reply = Reply::capture_exact(input).unwrap();
    let entries = reply.extensions();
    assert_eq!(entries.len(), 4);
    for (entry, uri) in entries.iter().zip(["one", "one", "two", "outer"]) {
        assert_eq!(entry.namespace("v"), Some(uri));
    }
    assert_eq!(entries[1].raw, r#"<b xmlns:v="one">c&#13;d</b>"#);
    let bytes = reply.to_bytes().unwrap();
    let recaptured = Reply::capture_exact(&bytes).unwrap();
    for (a, b) in entries.iter().zip(recaptured.extensions()) {
        assert_eq!(a.raw, b.raw);
        assert_eq!(a.namespace("v"), b.namespace("v"));
    }
    for policy in [Policy::Ignore, Policy::Preserve] {
        let decoder = Decoder::builder()
            .extensions(policy)
            .limits(xml::Limits {
                text: 3,
                ..Default::default()
            })
            .build()
            .unwrap();
        assert!(
            decoder
                .capture_exact::<Reply>(b"<Reply><u>abc</u></Reply>")
                .is_ok()
        );
        assert!(
            decoder
                .capture_exact::<Reply>(b"<Reply><u>&amp;</u></Reply>")
                .is_err()
        );
    }
}

#[test]
fn wide_attributes_keep_claims_exclusions_and_extension_positions_separate() {
    #[xml]
    struct Record {
        #[xml(attribute)]
        id: u16,

        #[xml(skip, attribute)]
        secret: String,

        #[xml(attribute)]
        version: u8,
    }
    for count in [0, 13, 14, 15, 16, 17, 31, 64, 123] {
        let mut wire = String::from("<Record version='2'");
        for i in 0..count {
            use std::fmt::Write;
            write!(wire, " x{i}='{i}'").unwrap();
        }
        wire.push_str(" secret='hidden' id='42' tail='yes'/>");
        let capture = Record::decoder()
            .extensions(Policy::Preserve)
            .capture_exact(wire.as_bytes())
            .unwrap();
        assert_eq!((capture.id, capture.version), (42, 2));
        assert_eq!(capture.secret, "");
        assert_eq!(capture.extensions().len(), count + 1);
        let last = capture.extensions().last().unwrap();
        assert_eq!(last.name(), Name::new("", "tail"));
        assert_eq!(last.position, count + 3);
        let saved = capture.to_xml().unwrap();
        assert!(!saved.contains("hidden"));
        let doc = xml::Document::parse(saved.as_bytes()).unwrap();
        assert_eq!(doc.root().attribute("id").unwrap(), "42");
        assert_eq!(doc.root().attribute("tail").unwrap(), "yes");
        for i in 0..count {
            assert_eq!(
                doc.root().attribute(format!("x{i}").as_str()).unwrap(),
                i.to_string()
            );
        }
    }
}

#[test]
fn preserved_runs_sort_around_extensions_and_reordered_fields() {
    #[xml(fidelity=Fidelity::Preserved, extensions=Policy::Preserve)]
    struct Batch {
        a: Vec<u8>,
        b: Vec<u8>,
    }

    for width in [2, 5, 17] {
        let a = "<a>0&#49;</a>".repeat(width);
        let b = "<b><![CDATA[02]]></b>".repeat(width);
        let input = format!(r#"<Batch xmlns:v="urn:v">{b}<v:first/>{a}<v:second/>{a}{b}</Batch>"#);
        let batch = Batch::capture_exact(input.as_bytes()).unwrap();
        assert_eq!(batch.to_xml().unwrap(), input);
        assert_eq!(batch.extensions()[0].position, width);
        assert_eq!(batch.extensions()[1].position, 2 * width + 1);
        let semantic = Batch::decoder()
            .fidelity(Fidelity::Semantic)
            .capture_exact(input.as_bytes())
            .unwrap();
        let wire = semantic.to_bytes().unwrap();
        let recaptured = Batch::capture_exact(&wire).unwrap();
        assert_eq!(recaptured.extensions()[0].position, width);
        assert_eq!(recaptured.extensions()[1].position, 2 * width + 1);
    }
}

#[test]
fn generated_child_between_preserved_fields_keeps_its_own_fragment() {
    #[xml(fidelity=Fidelity::Preserved)]
    struct Record {
        a: u8,

        #[xml(write_only, default = 2)]
        generated: u8,

        b: u8,
        c: u8,
    }
    let record = Record::capture_exact(b"<Record><a>01</a><b>03</b><c>04</c></Record>").unwrap();
    assert_eq!(
        record.to_xml().unwrap(),
        r#"<Record><a>01</a><b>03</b><c>04</c><generated xmlns="">2</generated></Record>"#
    );
}

#[test]
fn changing_row_widths_preserve_values_and_extension_positions() {
    use std::fmt::Write;

    #[xml(fidelity=Fidelity::Preserved, extensions=Policy::Preserve)]
    struct Batch {
        row: Vec<Row>,
    }

    #[xml]
    struct Row {
        x: Vec<u32>,
    }

    let widths = [9, 10, 11, 17, 18, 21, 0, 5, 17];
    let mut input = String::from(r#"<Batch xmlns:v="urn:vendor">"#);
    for width in widths {
        input.push_str("<row>");
        for i in 0..width {
            if i == 18 {
                input.push_str("<v:marker/>");
            }
            write!(input, "<x>{i}&#49;</x>").unwrap();
        }
        input.push_str("</row>");
    }
    input.push_str("</Batch>");
    let captured = Batch::capture_exact(input.as_bytes()).unwrap();
    assert_eq!(captured.row.len(), widths.len());
    for (row, width) in captured.row.iter().zip(widths) {
        assert_eq!(row.x, (0..width).map(|i| i * 10 + 1).collect::<Vec<_>>());
    }
    assert_eq!(
        captured.to_xml().unwrap(),
        input.replace("<row></row>", "<row/>")
    );
}

#[test]
fn preserved_replacements_do_not_inherit_read_only_fields() {
    #[xml]
    struct Response {
        #[xml(read_only, name = "token")]
        secret: String,
        #[xml(write_only, default="redacted".into())]
        #[xw(name = "token")]
        public: String,
        #[xml(attribute, read_only, name = "id")]
        original: u8,
        #[xml(attribute, write_only, default = 9)]
        #[xw(name = "id")]
        replacement: u8,
        stable: u8,
    }
    let wire = b"<Response id='007'><token>original</token><stable>003</stable></Response>";
    let doc = Response::decoder()
        .fidelity(Fidelity::Preserved)
        .capture_exact(wire)
        .unwrap();
    assert_eq!((&*doc.secret, doc.original), ("original", 7));
    let output = doc.to_xml().unwrap();
    assert!(output.contains("<stable>003</stable>"));
    assert!(!output.contains("original"));
    let parsed = Response::decode_exact(output.as_bytes()).unwrap();
    assert_eq!((parsed.secret.as_str(), parsed.original), ("redacted", 9));
    let exact = Response::decoder()
        .fidelity(Fidelity::Exact)
        .capture_exact(wire)
        .unwrap();
    assert_eq!(exact.to_bytes().unwrap(), wire);
    let retained = Response::decoder()
        .extensions(Policy::Preserve)
        .capture_exact(
            b"<Response id='7'><token extra='1'>original</token><stable>3</stable></Response>",
        )
        .unwrap();
    assert_eq!(retained.to_bytes(), Err(EncodeError::UnmatchedOwner));
}

#[test]
fn preserved_swapped_names_keep_their_own_values() {
    #[xml]
    struct Swap {
        #[xr(name = "a")]
        #[xw(name = "b")]
        first: Vec<u8>,
        #[xr(name = "b")]
        #[xw(name = "a")]
        second: Vec<u8>,
    }
    for width in [1, 12] {
        let input = format!("<Swap>{}</Swap>", "<a>1</a><b>2</b>".repeat(width));
        let doc = Swap::decoder()
            .fidelity(Fidelity::Preserved)
            .capture_exact(input.as_bytes())
            .unwrap();
        let output = doc.to_bytes().unwrap();
        let parsed = Swap::decode_exact(&output).unwrap();
        assert_eq!(parsed.first, vec![2; width]);
        assert_eq!(parsed.second, vec![1; width]);
    }
}

#[test]
fn flattened_input_does_not_supply_a_replacement_owners_spelling() {
    #[xml]
    struct Input {
        #[xml(attribute)]
        id: u8,
        secret: String,
    }
    #[xml]
    #[derive(Default)]
    struct Output {
        #[xml(attribute)]
        id: u8,
        secret: String,
    }
    #[xml]
    struct Owner {
        #[xml(flatten, read_only)]
        input: Input,
        #[xml(flatten, write_only)]
        output: Output,
    }
    let doc = Owner::decoder()
        .fidelity(Fidelity::Preserved)
        .capture_exact(b"<Owner id='42'><secret>input</secret></Owner>")
        .unwrap();
    assert_eq!(doc.input.id, 42);
    assert_eq!(doc.input.secret, "input");
    let output = doc.to_xml().unwrap();
    assert!(output.contains("id=\"0\""));
    assert!(!output.contains("input"));
}
