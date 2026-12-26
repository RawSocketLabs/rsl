//! Handwritten codecs exercise the same boundaries as generated implementations.
use std::borrow::Cow;
use xml::{
    DecodeError, ElementReader, ElementWriter, EncodeError, ErrorKind, Limits, Match, Name, Reader,
    ValueError, ValueWriter, Writer, XmlDecode, XmlDecodeValue, XmlElement, XmlEncode,
    XmlEncodeValue,
};

const SOAP: &str = "http://www.w3.org/2003/05/soap-envelope";
const DEVICE: &str = "urn:device";

#[derive(Debug, PartialEq)]
enum Command<'a> {
    SetChannel(u16),
    SetName(Cow<'a, str>),
    Reboot,
}

impl XmlElement for Command<'_> {
    fn element_name(&self) -> Name<'_> {
        Name::new(
            DEVICE,
            match self {
                Self::SetChannel(_) => "SetChannel",
                Self::SetName(_) => "SetName",
                Self::Reboot => "Reboot",
            },
        )
    }
    fn match_name(n: Name<'_>) -> Match {
        if n.namespace == DEVICE && matches!(n.local, "SetChannel" | "SetName" | "Reboot") {
            Match::Exact
        } else {
            Match::None
        }
    }
}
impl XmlEncode for Command<'_> {
    fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
        match self {
            Self::SetChannel(x) => e.text(x),
            Self::SetName(s) => e.text(s),
            Self::Reboot => Ok(()),
        }
    }
}
impl<'de> XmlDecode<'de> for Command<'de> {
    fn xml_decode(e: &mut ElementReader<'de, '_>) -> Result<Self, DecodeError> {
        match e.name().local {
            "SetChannel" => Ok(Self::SetChannel(e.text()?)),
            "SetName" => Ok(Self::SetName(e.text()?)),
            "Reboot" => Ok(Self::Reboot),
            _ => Err(DecodeError::Unexpected),
        }
    }
}

#[derive(Debug, PartialEq)]
struct Envelope<'a> {
    id: &'a str,
    body: Command<'a>,
}

impl XmlElement for Envelope<'_> {
    fn element_name(&self) -> Name<'_> {
        Name::new(SOAP, "Envelope")
    }
    fn match_name(n: Name<'_>) -> Match {
        if n == Name::new(SOAP, "Envelope") {
            Match::Exact
        } else {
            Match::None
        }
    }
}

struct Body<'a>(&'a Command<'a>);
impl XmlEncode for Body<'_> {
    fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
        e.child(self.0)
    }
}
impl XmlEncode for Envelope<'_> {
    fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
        e.attribute("id", self.id)?;
        e.element((SOAP, "Body"), &Body(&self.body))
    }
}
impl<'de> XmlDecode<'de> for Envelope<'de> {
    fn xml_decode(e: &mut ElementReader<'de, '_>) -> Result<Self, DecodeError> {
        e.claim_attributes(|name| name == Name::new(SOAP, "role"));
        let id = e.attribute("id")?;
        let body = e
            .next_child(|b| {
                if b.name() != Name::new(SOAP, "Body") {
                    return Err(DecodeError::Unexpected);
                }
                b.child()
            })?
            .ok_or(DecodeError::Missing)?;
        Ok(Self { id, body })
    }
}

#[test]
fn typed_envelope_and_choice() {
    let bytes=br#"<?xml version="1.0"?><s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" id="a">
<s:Body><SetChannel xmlns="urn:device"> 42 </SetChannel></s:Body></s:Envelope><!--end-->"#;
    let env = Envelope::decode_exact(bytes).unwrap();
    assert_eq!(
        env,
        Envelope {
            id: "a",
            body: Command::SetChannel(42)
        }
    );
    assert!(bytes.as_ptr_range().contains(&env.id.as_ptr()));
    let output = env.to_bytes().unwrap();
    assert_eq!(xml::from_slice::<Envelope>(&output).unwrap(), env);
    assert_eq!(
        Command::Reboot.to_xml().unwrap(),
        r#"<n:Reboot xmlns:n="urn:device"/>"#
    );
    assert_eq!(
        Command::SetName(Cow::Borrowed("A&B")).to_xml().unwrap(),
        r#"<n:SetName xmlns:n="urn:device">A&amp;B</n:SetName>"#
    );
}

#[test]
fn root_visitor_keeps_input_borrows_and_inherited_bindings() {
    let input = br#"<?xml version="1.0"?><Reply id="42" xmlns:d="urn:device">
        <d:SetName>rooftop</d:SetName>
    </Reply><!--end-->"#;
    let expected = String::from("42");
    let (id, command) = Reader::new(input)
        .visit_root(|root| {
            let id: &str = root.attribute("id")?;
            if id != expected {
                return Err(DecodeError::Unexpected);
            }
            Ok((id, root.child::<Command>()?))
        })
        .unwrap();
    assert!(input.as_ptr_range().contains(&id.as_ptr()));
    assert!(matches!(
        command,
        Command::SetName(Cow::Borrowed("rooftop"))
    ));
}

#[test]
fn root_visitor_checks_the_whole_document_and_preserves_errors() {
    let mut advanced = Reader::new(b"<Reply><Child/></Reply>");
    advanced.next_event().unwrap();
    assert_eq!(
        advanced.visit_root(|_| panic!("already started")),
        Err::<(), _>(DecodeError::Unexpected)
    );
    assert_eq!(
        Reader::new(b"<Reply/>").visit_root(|_| Err::<(), _>(DecodeError::Ambiguous)),
        Err(DecodeError::Ambiguous)
    );
    for input in [
        "<Reply><Unclaimed/></Reply>",
        "<Reply>non-whitespace</Reply>",
        "<Reply/><Extra/>",
        "<Reply/><!--",
        "<Reply>",
    ] {
        assert!(
            Reader::from_text(input).visit_root(|_| Ok(())).is_err(),
            "{input}"
        );
    }
    let limits = Limits {
        elements: 1,
        ..Limits::default()
    };
    let result = Reader::with_limits(b"<Reply><Child/></Reply>", limits).visit_root(|root| {
        assert_eq!(root.name(), "Reply".into());
        root.skip()
    });
    assert!(matches!(
        result,
        Err(DecodeError::Xml(xml::Error {
            kind: ErrorKind::Limit,
            ..
        }))
    ));
}

#[test]
fn borrowing_and_transformed_text() {
    let a = xml::from_str::<Command>("<SetName xmlns='urn:device'>abc</SetName>").unwrap();
    assert!(matches!(a, Command::SetName(Cow::Borrowed("abc"))));
    let b = xml::from_str::<Command>(
        "<SetName xmlns='urn:device'>a&amp;<!--x--><![CDATA[b]]></SetName>",
    )
    .unwrap();
    assert!(matches!(b,Command::SetName(Cow::Owned(s)) if s=="a&b"));
    let bad = br#"<Envelope xmlns="http://www.w3.org/2003/05/soap-envelope" id="a&amp;b"/>"#;
    assert_eq!(
        Envelope::decode_exact(bad),
        Err(DecodeError::Value(ValueError::BorrowRequired))
    );
}

#[test]
fn enclosing_protocol_claims_are_scoped_and_match_expanded_names() {
    fn read(input: &[u8]) -> Result<u32, DecodeError> {
        Reader::new(input).visit_root(|root| {
            root.configure(xml::Config::new().unknown_attributes(xml::ExtensionPolicy::Deny))?;
            let id = root
                .next_child(|outer| {
                    outer.claim_attributes(|name| name == Name::new("urn:wrapper", "role"));
                    outer
                        .next_child(|entry| {
                            let id = entry.attribute::<u32>("id")?;
                            assert_eq!(entry.attribute::<&str>(("urn:wrapper", "role"))?, "app");
                            entry.value::<String>("Label")?;
                            Ok(id)
                        })?
                        .ok_or(DecodeError::Missing)
                })?
                .ok_or(DecodeError::Missing)?;
            root.next_child(|_| Ok(()))?;
            Ok(id)
        })
    }
    let wire = r#"<Root xmlns:p="urn:wrapper"><Outer p:role="outer">
        <Entry p:role="app" id="37"><Label p:role="leaf">A</Label></Entry>
    </Outer><Sibling/></Root>"#;
    assert_eq!(read(wire.as_bytes()), Ok(37));
    for (input, expected) in [
        (wire.replace("p:role=\"leaf\"", "role=\"leaf\""), "role"),
        (
            wire.replace("<Label ", "<Label xmlns:p='urn:other' "),
            "p:role",
        ),
        (
            wire.replace("<Sibling", "<Sibling p:role='outside'"),
            "p:role",
        ),
        (wire.replace("p:role=\"outer\"", "p:other='x'"), "p:other"),
    ] {
        let error = read(input.as_bytes()).unwrap_err();
        assert_eq!(error.unknown_name(input.as_bytes()), Some(expected));
    }
}

#[test]
fn enclosing_protocol_claims_leave_other_extensions_intact() {
    let input = br#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"
        xmlns:v="urn:vendor" id="a">
        <s:Body><SetChannel xmlns="urn:device" s:role="ignored" v:role="receiver">42</SetChannel></s:Body>
    </s:Envelope>"#;
    let captured = xml::Decoder::builder()
        .unknown_attributes(xml::ExtensionPolicy::Preserve)
        .max_extensions(1)
        .build()
        .unwrap()
        .capture_exact::<Envelope>(input)
        .unwrap();
    assert_eq!(captured.extensions().len(), 1);
    assert_eq!(
        captured.extensions()[0].name(),
        Name::new("urn:vendor", "role")
    );
    assert_eq!(captured.body, Command::SetChannel(42));
}

#[test]
fn strict_boundaries_and_limits() {
    for input in [
        "<Reboot xmlns='urn:other'/>",
        "<Reboot xmlns='urn:device'><extra/></Reboot>",
        "<Reboot xmlns='urn:device'>data</Reboot>",
        "<SetName xmlns='urn:device'><x/></SetName>",
        "<Reboot xmlns='urn:device'/>garbage",
        "<Reboot xmlns='urn:device'/><extra/>",
    ] {
        assert!(xml::from_str::<Command>(input).is_err(), "{input}");
    }
    let r = Reader::with_limits(
        b"<Reboot xmlns='urn:device'/>",
        Limits {
            depth: 0,
            ..Limits::default()
        },
    );
    assert!(
        matches!(r.decode_exact::<Command>(),Err(DecodeError::Xml(e)) if e.kind==ErrorKind::Limit)
    );
    assert!(
        matches!(Command::decode_exact(b"\xff"),Err(DecodeError::Xml(e)) if e.kind==ErrorKind::Character)
    );
}

#[test]
fn ranked_dispatch() {
    use Match::{Exact, Fallback, None as Miss};
    assert_eq!(Match::select([Fallback, Fallback, Exact]), Ok(Some(2)));
    assert_eq!(Match::select([Exact, Fallback]), Ok(Some(0)));
    assert_eq!(Match::select([Miss, Fallback]), Ok(Some(1)));
    assert_eq!(Match::select([Miss]), Ok(None));
    assert_eq!(Match::select([Exact, Exact]), Err(DecodeError::Ambiguous));
    assert_eq!(
        Match::select([Fallback, Fallback]),
        Err(DecodeError::Ambiguous)
    );
}

#[test]
fn scalar_domains() {
    assert_eq!(u16::decode_value("65536".into()), Err(ValueError::Invalid));
    assert_eq!(i32::decode_value(" -12 ".into()), Ok(-12));
    assert_eq!(bool::decode_value(" 1 ".into()), Ok(true));
    assert_eq!(bool::decode_value("TRUE".into()), Err(ValueError::Invalid));
    assert_eq!(String::decode_value(" 1 ".into()).unwrap(), " 1 ");
    assert_eq!(
        xml::from_str::<Command>("<SetChannel xmlns='urn:device'>-1</SetChannel>"),
        Err(DecodeError::Value(ValueError::Invalid))
    );
}

#[derive(Debug, PartialEq)]
struct Hertz(u32);

impl XmlEncodeValue for Hertz {
    fn encode_value(&self, w: &mut ValueWriter<'_>) -> Result<(), EncodeError> {
        self.0.encode_value(w)
    }
}
impl XmlDecodeValue<'_> for Hertz {
    fn decode_value(s: Cow<'_, str>) -> Result<Self, ValueError> {
        u32::decode_value(s).map(Self)
    }
}
impl XmlElement for Hertz {
    fn element_name(&self) -> Name<'_> {
        "Frequency".into()
    }
    fn match_name(n: Name<'_>) -> Match {
        if n == "Frequency".into() {
            Match::Exact
        } else {
            Match::None
        }
    }
}
impl XmlEncode for Hertz {
    fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
        e.value("Hz", self)
    }
    fn encode_document(&self, w: &mut Writer<'_>) -> Result<(), EncodeError> {
        w.start(self.element_name())?;
        w.attribute("unit", "Hz")?;
        w.element("Value", self)?;
        w.end()?;
        Ok(())
    }
}
impl<'de> XmlDecode<'de> for Hertz {
    fn xml_decode(e: &mut ElementReader<'de, '_>) -> Result<Self, DecodeError> {
        while let Some(hz) = e.next_child(|c| {
            if c.name() == "Value".into() {
                c.value("Hz").map(Some)
            } else {
                c.skip()?;
                Ok(None)
            }
        })? {
            if let Some(hz) = hz {
                return Ok(hz);
            }
        }
        Err(DecodeError::Missing)
    }
}

#[test]
fn scalar_and_element_implementations_coexist() {
    let bytes = xml::to_vec(&Hertz(123)).unwrap();
    assert_eq!(
        bytes,
        br#"<Frequency unit="Hz"><Value><Hz>123</Hz></Value></Frequency>"#
    );
    assert_eq!(Hertz::decode_exact(&bytes), Ok(Hertz(123)));
    let input = "<Frequency><Unknown><a/><b/></Unknown><Value><Hz>9</Hz></Value></Frequency>";
    assert_eq!(xml::from_str::<Hertz>(input), Ok(Hertz(9)));
    for input in [
        "<Frequency><Value><Hz>1</Hz><Hz>2</Hz></Value></Frequency>",
        "<Frequency><Value/><Hz>2</Hz></Frequency>",
        "<Frequency><Unknown><oops></Unknown></Frequency>",
    ] {
        assert!(xml::from_str::<Hertz>(input).is_err());
    }
}

#[test]
fn malformed_content_cannot_fall_back_after_consumption() {
    #[derive(Debug)]
    struct Lenient;
    impl XmlElement for Lenient {
        fn element_name(&self) -> Name<'_> {
            "Root".into()
        }
        fn match_name(_: Name<'_>) -> Match {
            Match::Fallback
        }
    }
    impl<'de> XmlDecode<'de> for Lenient {
        fn xml_decode(e: &mut ElementReader<'de, '_>) -> Result<Self, DecodeError> {
            let _ignored = e.text::<u16>().unwrap_or_default();
            Ok(Self)
        }
    }
    assert!(matches!(
        xml::from_str::<Lenient>("<Root>bad</Root>"),
        Err(DecodeError::Value(ValueError::Invalid))
    ));
}

#[test]
fn scalar_staging_preserves_utf8_and_discards_failed_writes() {
    struct Fragments<'a>(&'a str);
    impl XmlEncodeValue for Fragments<'_> {
        fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), EncodeError> {
            out.push_str(self.0);
            out.push_str("測");
            out.push_str("<&");
            Ok(())
        }
    }

    struct Failed;
    impl XmlEncodeValue for Failed {
        fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), EncodeError> {
            out.push_str("partial");
            out.push_str("this must not escape even after spilling to the heap");
            Err(EncodeError::InvalidValue)
        }
    }

    struct Record<'a>(Fragments<'a>);
    impl XmlEncode for Record<'_> {
        fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
            assert_eq!(e.attribute("bad", &Failed), Err(EncodeError::InvalidValue));
            assert_eq!(e.text(&Failed), Err(EncodeError::InvalidValue));
            e.attribute("a", &self.0)?;
            e.text(&self.0)
        }
    }

    for len in [0, 35, 37, 38, 39, 40, 41, 128] {
        let prefix = "a".repeat(len);
        let mut bytes = Vec::new();
        let mut writer = Writer::new(&mut bytes);
        writer.element("r", &Record(Fragments(&prefix))).unwrap();
        writer.finish().unwrap();
        let escaped = format!("{prefix}測&lt;&amp;");
        assert_eq!(
            bytes,
            format!(r#"<r a="{escaped}">{escaped}</r>"#).as_bytes()
        );
    }
}

#[test]
fn completion_keeps_attribute_policy() {
    let input = br#"<Frequency><Value><Hz unknown="1">9</Hz></Value></Frequency>"#;
    let decoder = xml::Decoder::builder()
        .unknown_attributes(xml::ExtensionPolicy::Deny)
        .build()
        .unwrap();
    assert!(matches!(
        decoder.decode_exact::<Hertz>(input),
        Err(DecodeError::Unknown {
            attribute: true,
            ..
        })
    ));
}

#[test]
fn integer_elements_and_staged_values_match_decimal_spelling() {
    fn check<T: XmlEncode + XmlEncodeValue + ToString + Copy>(value: T) {
        let decimal = value.to_string();
        let mut staged = String::new();
        value
            .encode_value(&mut ValueWriter::new(&mut staged))
            .unwrap();
        assert_eq!(staged, decimal);
        let mut bytes = Vec::new();
        let mut writer = Writer::new(&mut bytes);
        writer.element("v", &value).unwrap();
        writer.finish().unwrap();
        assert_eq!(bytes, format!("<v>{decimal}</v>").as_bytes());
    }
    macro_rules! limits {
        ($($ty:ty),*) => {$(
            check(<$ty>::MIN);
            check(0 as $ty);
            check(<$ty>::MAX);
        )*};
    }
    limits!(
        u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize
    );
}

#[test]
fn attribute_validation_rejects_controls_and_split_noncharacters_before_writing() {
    for prefix in [0, 14, 15, 16, 254, 255, 256, 511] {
        let mut bytes = Vec::new();
        let mut w = Writer::new(&mut bytes);
        w.start("r").unwrap();
        for bad in ["\0", "\u{b}", "\u{1f}", "\u{fffe}", "\u{ffff}"] {
            let value = format!("{}{bad}", "x".repeat(prefix));
            let error = w.attribute("a", &value).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Character);
            assert_eq!(error.offset, 2);
        }
        let good = format!("{}\u{fffd}📡\t\n\r<&\"", "x".repeat(prefix));
        w.attribute("a", &good).unwrap();
        w.end().unwrap();
        w.finish().unwrap();
        let expected = format!(
            "<r a=\"{}�📡&#9;&#10;&#13;&lt;&amp;&quot;\"/>",
            "x".repeat(prefix)
        );
        assert_eq!(bytes, expected.as_bytes());
    }
}

#[test]
fn string_dispatch_respects_custom_exact_decoder() {
    #[derive(Debug, PartialEq)]
    struct Custom;

    impl XmlElement for Custom {
        fn element_name(&self) -> Name<'_> {
            Name::new("", "Custom")
        }
        fn match_name(_: Name<'_>) -> Match {
            Match::Exact
        }
    }
    impl<'de> XmlDecode<'de> for Custom {
        fn xml_decode(_: &mut ElementReader<'de, '_>) -> Result<Self, DecodeError> {
            Ok(Self)
        }
        fn decode_exact(bytes: &'de [u8]) -> Result<Self, DecodeError> {
            assert_eq!(bytes, b"<Custom/>");
            Err(DecodeError::Unexpected)
        }
    }
    assert_eq!(
        xml::from_str::<Custom>("<Custom/>"),
        Err(DecodeError::Unexpected)
    );
}

#[test]
fn string_reader_enforces_byte_limits_before_character_checks() {
    let text = "<X>測</X>";
    let mut limits = Limits {
        bytes: text.len(),
        ..Limits::default()
    };
    assert!(
        Reader::from_text_with_limits(text, limits)
            .next_event()
            .unwrap()
            .is_some()
    );
    limits.bytes -= 1;
    for input in [text, "<X>測\0</X>"] {
        let error = Reader::from_text_with_limits(input, limits)
            .next_event()
            .unwrap_err();
        assert_eq!((error.kind, error.offset), (ErrorKind::Limit, 0));
    }
    let error = Reader::new(b"<X>\xff</X>").next_event().unwrap_err();
    assert_eq!((error.kind, error.offset), (ErrorKind::Character, 3));
}

/// Standalone macro users can name the matcher without the runtime derive feature.
#[test]
fn generated_name_matching_agrees_with_expanded_names() {
    let names = [
        Name::new("", "A"),
        Name::new("", "B"),
        Name::new("urn:x", "A"),
        Name::new("urn:y", "A"),
        Name::new("urn:x", "測"),
    ];
    for actual in names {
        for expected in names {
            let rank = if actual == expected {
                Match::Exact
            } else {
                Match::None
            };
            assert_eq!(xml::__private::named(actual, expected), rank);
        }
    }
}
