//! Optional and lexical values.
#![cfg(feature = "derive")]
use xml::{Nullable, Preserved, RawText, xml};

#[xml]
struct Sample {
    value: Option<Nullable<String>>,
}
#[test]
fn nil_absent_empty() {
    for v in [
        None,
        Some(Nullable::Nil),
        Some(Nullable::Value(String::new())),
        Some(Nullable::Value("x".into())),
    ] {
        let s = Sample { value: v };
        assert_eq!(
            Sample::decode_exact(&s.to_bytes().unwrap()).unwrap().value,
            s.value
        );
    }
    for bad in [" ", "x", "<child/>"] {
        let input = format!(
            "<Sample><value xmlns:i='{}' i:nil='1'>{bad}</value></Sample>",
            xml::XSI
        );
        assert!(Sample::decode_exact(input.as_bytes()).is_err());
    }
}
#[xml]
struct Spelling<'a> {
    count: Preserved<'a, u32>,
    source: RawText<'a>,
}
#[test]
fn lexical() {
    let input = b"<Spelling><count>00&#49;</count><source><![CDATA[a&b]]>&amp;</source></Spelling>";
    let s = Spelling::decode_exact(input).unwrap();
    assert_eq!(*s.count, 1);
    assert_eq!(s.count.raw().as_str(), "00&#49;");
    assert_eq!(s.to_bytes().unwrap(), input);
}
#[derive(Debug, PartialEq)]
struct Id(u16);
mod hex {
    use super::Id;
    pub(super) fn encode(id: &Id) -> Result<String, xml::EncodeError> {
        if id.0 == 0 {
            return Err(xml::EncodeError::InvalidValue);
        }
        Ok(format!("{:x}", id.0))
    }
    pub(super) fn decode(text: impl AsRef<str>) -> Result<Id, xml::ValueError> {
        u16::from_str_radix(text.as_ref(), 16)
            .map(Id)
            .map_err(|_| xml::ValueError::Invalid)
    }
}
#[xml]
#[derive(Debug, PartialEq)]
struct Custom {
    #[xml(attribute,with=hex)]
    id: Id,

    #[xml(with=hex,cdata)]
    other: Option<Id>,

    #[xml(cdata)]
    message: String,
}
#[test]
fn custom_and_cdata() {
    let c = Custom {
        id: Id(10),
        other: Some(Id(255)),
        message: "a]]>b\r\n&<".into(),
    };
    let xml = c.to_xml().unwrap();
    assert!(xml.contains("id=\"a\""));
    assert!(xml.contains("<![CDATA[ff]]>"));
    assert_eq!(Custom::decode_exact(xml.as_bytes()).unwrap(), c);
}

#[xml(ns = "urn:test")]
struct Switches {
    #[xml(attribute, ns = "urn:attr")]
    enabled: bool,

    #[xml(list)]
    values: Vec<bool>,
}
#[test]
fn boolean_and_prefix_preferences() {
    let s = Switches {
        enabled: true,
        values: vec![true, false],
    };
    let enc = xml::Encoder::new()
        .prefix("urn:attr", "n")
        .unwrap()
        .numeric_booleans(true);
    let text = enc.to_xml(&s).unwrap();
    assert!(text.contains("n:enabled=\"1\""));
    assert!(text.contains(">1 0<"));
    assert!(Switches::decode_exact(text.as_bytes()).unwrap().enabled);
    let input=br#"<Switches xmlns="urn:test" xmlns:t="urn:attr" t:enabled="true" vendor="v"><values>false true</values></Switches>"#;
    let captured = Switches::decoder()
        .extensions(xml::ExtensionPolicy::Preserve)
        .capture_exact(input)
        .unwrap();
    let text = enc.to_xml(&captured).unwrap();
    assert!(text.contains("t:enabled=\"1\""));
    assert!(text.contains(">0 1<"));
}

struct Mixed<'a>(RawText<'a>);
impl xml::XmlElement for Mixed<'_> {
    fn element_name(&self) -> xml::Name<'_> {
        "mixed".into()
    }
    fn match_name(_: xml::Name<'_>) -> xml::Match {
        xml::Match::Exact
    }
}
impl xml::XmlEncode for Mixed<'_> {
    fn xml_encode(&self, e: &mut xml::ElementWriter<'_>) -> Result<(), xml::EncodeError> {
        e.value("first", &1u8)?;
        e.text("]]")?;
        self.0.xml_encode(e)?;
        e.value("last", &2u8)
    }
}
#[test]
fn no_whitespace_in_mixed_content() {
    let spelling =
        Spelling::decode_exact(b"<Spelling><count>1</count><source>></source></Spelling>").unwrap();
    let out = xml::Encoder::new()
        .indent(2)
        .to_xml(&Mixed(spelling.source))
        .unwrap();
    assert_eq!(out, "<mixed><first>1</first>]]&gt;<last>2</last></mixed>");
}
#[test]
fn rollback() {
    let mut out = vec![0];
    let v = Custom {
        id: Id(0),
        other: None,
        message: String::new(),
    };
    assert!(v.encode_into(&mut out).is_err());
    assert_eq!(out, [0]);
    let captured = Custom::capture_exact(b"<Custom id='0'><message/></Custom>").unwrap();
    assert!(captured.encode_into(&mut out).is_err());
    assert_eq!(out, [0]);
}

#[test]
fn lexical_line_endings_do_not_merge() {
    use xml::XmlEncode;
    struct Pair<'a>(RawText<'a>, RawText<'a>);
    impl XmlEncode for Pair<'_> {
        fn xml_encode(&self, e: &mut xml::ElementWriter<'_>) -> Result<(), xml::EncodeError> {
            self.0.xml_encode(e)?;
            self.1.xml_encode(e)
        }
    }
    let a = Spelling::decode_exact(b"<Spelling><count>1</count><source>\r</source></Spelling>")
        .unwrap();
    let b = Spelling::decode_exact(b"<Spelling><count>1</count><source>\n</source></Spelling>")
        .unwrap();
    let mut out = vec![];
    let mut writer = xml::Writer::new(&mut out);
    writer.element("pair", &Pair(a.source, b.source)).unwrap();
    writer.finish().unwrap();
    assert_eq!(
        xml::Document::parse(&out).unwrap().root().text().unwrap(),
        "\n\n"
    );
}

#[test]
fn full_width_integers_and_long_strings_preserve_wire_values() {
    #[xml]
    #[derive(Debug, PartialEq)]
    struct Limits<'a> {
        #[xml(attribute)]
        min: i128,

        max: u128,
        owned: String,
        borrowed: &'a str,
        cow: std::borrow::Cow<'a, str>,
    }
    let long = "測".repeat(64);
    let value = Limits {
        min: i128::MIN,
        max: u128::MAX,
        owned: "<&".repeat(64),
        borrowed: &long,
        cow: std::borrow::Cow::Borrowed(&long),
    };
    let wire = value.to_xml().unwrap();
    assert!(wire.starts_with(&format!(
        r#"<Limits min="{}"><max>{}</max>"#,
        i128::MIN,
        u128::MAX
    )));
    assert_eq!(Limits::decode_exact(wire.as_bytes()).unwrap(), value);
}

#[test]
fn scalar_children_restore_prefixes_and_preserve_raw_text() {
    #[xml(fidelity=xml::Fidelity::Preserved)]
    struct Rows {
        #[xml(ns = "outer")]
        x: Vec<String>,

        #[xml(ns = "inner")]
        y: String,
    }
    let input = "<Rows xmlns:p=\"outer\"><p:x/><p:y xmlns:p=\"inner\">a&amp;b\r\nc</p:y><p:x>測</p:x><p:x>1&#50;3</p:x></Rows>";
    let rows = Rows::capture_exact(input.as_bytes()).unwrap();
    assert_eq!(rows.x, ["", "測", "123"]);
    assert_eq!(rows.y, "a&b\nc");
    assert_eq!(rows.to_xml().unwrap(), input);
}

#[test]
fn scalar_dispatch_handles_fallbacks_and_reports_token_offsets() {
    use xml::{DecodeError, ErrorKind as K, Limits};

    #[xml(read_only)]
    #[derive(Debug)]
    struct Rows {
        x: Vec<String>,
    }

    let input = b"<Rows><x></x><!-- gap --><?go?><x>a<![CDATA[b]]><!--c-->d</x ><x>next</x></Rows>";
    assert_eq!(Rows::decode_exact(input).unwrap().x, ["", "abd", "next"]);

    for (body, kind, token) in [
        ("<x>&bad;</x>", K::Reference, "&bad;"),
        ("<x>bad]]></x>", K::Syntax, "bad"),
        ("<x>1</xx>", K::Mismatch, "</xx>"),
        ("<x a='1' a='2'/>", K::Duplicate, "<x "),
        ("<x xmlns:p='local'>1</x><p:x/>", K::Namespace, "<p:x"),
    ] {
        let input = format!("<Rows><x>測</x>{body}</Rows>");
        let error = Rows::decoder()
            .build()
            .unwrap()
            .decode_located(input.as_bytes())
            .unwrap_err();
        assert!(matches!(error.kind,DecodeError::Xml(e) if e.kind==kind));
        assert_eq!(error.offset, input.find(token).unwrap());
    }

    let input = b"<Rows><x>&amp;</x></Rows>";
    for (limits, offset) in [
        (
            Limits {
                text: 4,
                ..Limits::default()
            },
            9,
        ),
        (
            Limits {
                elements: 1,
                ..Limits::default()
            },
            6,
        ),
        (
            Limits {
                depth: 1,
                ..Limits::default()
            },
            6,
        ),
    ] {
        let error = Rows::decoder()
            .limits(limits)
            .build()
            .unwrap()
            .decode_located(input)
            .unwrap_err();
        assert!(matches!(error.kind,DecodeError::Xml(e) if e.kind==K::Limit));
        assert_eq!(error.offset, offset);
    }
}

#[test]
fn direct_boolean_children_honor_the_encoder_spelling() {
    #[xml]
    struct Flags {
        flag: Vec<bool>,
    }
    let flags = Flags {
        flag: vec![true, false],
    };
    for (numeric, yes, no) in [(false, "true", "false"), (true, "1", "0")] {
        let encoder = xml::Encoder::new().numeric_booleans(numeric);
        let expected = format!("<Flags><flag>{yes}</flag><flag>{no}</flag></Flags>");
        assert_eq!(encoder.to_xml(&flags).unwrap(), expected);
    }
}
