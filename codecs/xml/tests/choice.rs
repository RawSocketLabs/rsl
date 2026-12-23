//! Discriminated and open XML enums.
#![cfg(feature = "derive")]
use xml::{DecodeError, ExtensionPolicy, Fidelity, Match, RawElement, XmlElement, xml};

#[xml(text)]
#[derive(Debug, PartialEq)]
enum Mode {
    #[xml(other)]
    Unknown(String),
    #[xml(name = "on-air")]
    Active,
    Off,
}

#[xml]
struct Status {
    #[xml(attribute)]
    mode: Mode,

    #[xml(list)]
    history: Vec<Mode>,
}

#[test]
fn scalar_positions() {
    let m = Mode::decode_exact(b"<Mode>on-air</Mode>").unwrap();
    assert_eq!(m, Mode::Active);
    assert_eq!(m.to_xml().unwrap(), "<Mode>on-air</Mode>");
    let input = br#"<Status mode="A&amp;B"><history>Off on-air other</history></Status>"#;
    let s = Status::decode_exact(input).unwrap();
    assert_eq!(s.mode, Mode::Unknown("A&B".into()));
    assert_eq!(
        s.history,
        [Mode::Off, Mode::Active, Mode::Unknown("other".into())]
    );
    assert_eq!(s.to_bytes().unwrap(), input);
}

#[xml(tag = "type", attribute)]
#[derive(Debug, PartialEq)]
enum Command {
    Ping,
    #[xml(name = "set")]
    Set {
        #[xml(attribute)]
        id: u8,
        mode: Mode,
    },
    Number(u8),
    #[xml(other)]
    Vendor(String),
}

#[test]
fn attribute_payloads() {
    for input in [
        r#"<Command type="Ping"/>"#,
        r#"<Command type="set" id="1"><mode>Off</mode></Command>"#,
        r#"<Command type="Number">2</Command>"#,
        r#"<Command type="x&amp;y"/>"#,
    ] {
        let value = Command::decoder()
            .extensions(ExtensionPolicy::Deny)
            .decode_exact(input.as_bytes())
            .unwrap();
        assert_eq!(value.to_xml().unwrap(), input);
    }
    for bad in [
        "<Command/>",
        "<Command type='Number'>256</Command>",
        "<Command type='set'/>",
        "<Command type='Ping' type='Vendor'/>",
    ] {
        assert!(Command::decode_exact(bad.as_bytes()).is_err(), "{bad}");
    }
}

#[xml]
struct Request {
    action: Command,
}

#[test]
fn tagged_uses_field_name_and_preserves_unknown_payload() {
    let input = br#"<Request><action type="x" extra="1"><child/></action></Request>"#;
    let r = Request::decoder()
        .extensions(ExtensionPolicy::Preserve)
        .capture_exact(input)
        .unwrap();
    assert_eq!(r.action, Command::Vendor("x".into()));
    assert_eq!(r.extensions().len(), 2);
    assert_eq!(r.to_bytes().unwrap(), input);
}

#[xml]
#[derive(Debug, PartialEq)]
enum Open {
    #[xml(other)]
    Other(RawElement),
    Known(u8),
}

#[xml(extensions=ExtensionPolicy::Preserve)]
struct Body {
    #[xml(element)]
    commands: Vec<Open>,

    auth: String,
}

#[test]
fn exact_sibling_beats_raw_and_preserves_namespace() {
    let input=br#"<Body xmlns:v="urn:vendor" xmlns:q="urn:q" flag="1"><v:extra a="q:T"><![CDATA[</x>]]><!-- </v:extra> --><q:a/></v:extra><auth>ok</auth><Known>2</Known></Body>"#;
    let body = Body::capture_exact(input).unwrap();
    assert_eq!(body.auth, "ok");
    assert_eq!(body.extensions().len(), 1);
    assert_eq!(body.commands.len(), 2);
    assert_eq!(body.commands[1], Open::Known(2));
    let raw = &body.commands[0];
    assert_eq!(raw.element_name(), ("urn:vendor", "extra").into());
    let xml = raw.to_xml().unwrap();
    assert!(xml.contains("xmlns:q=\"urn:q\""));
    assert!(xml.contains("<!-- </v:extra> -->"));
    assert!(Open::decode_exact(xml.as_bytes()).is_ok());
    let encoded = body.to_bytes().unwrap();
    assert_eq!(Body::capture_exact(&encoded).unwrap().commands.len(), 2);
    assert_eq!(Open::match_name("Known".into()), Match::Exact);
    assert_eq!(Open::match_name("other".into()), Match::Fallback);
}

#[test]
fn malformed_known_or_unknown_never_falls_back() {
    for bad in [
        "<Known>x</Known>",
        "<extra><broken></extra>",
        "<x:bad/>",
        "<extra>&bad;</extra>",
    ] {
        assert!(Open::decode_exact(bad.as_bytes()).is_err());
    }
    let value = Open::decoder()
        .extensions(ExtensionPolicy::Deny)
        .decode_exact(b"<Extra flag='ok'/>")
        .unwrap();
    assert_eq!(value.to_xml().unwrap(), "<Extra flag='ok'/>");
    assert!(
        Open::decoder()
            .max_depth(1)
            .decode_exact(b"<Extra><x/></Extra>")
            .is_err()
    );
}

#[xml]
struct Competing {
    #[xml(element)]
    first: Option<Open>,

    #[xml(element)]
    second: Option<Open>,
}
#[test]
fn competing_fallbacks_fail() {
    assert!(matches!(
        Competing::decode_exact(b"<Competing><x/></Competing>"),
        Err(DecodeError::Ambiguous)
    ));
}

#[xml(text)]
enum Closed {
    A,
    B,
}
#[xml(attribute, tag = "kind")]
enum Strict {
    A,
    B,
}
#[xml]
enum Lossy {
    Ping,
    #[xml(other)]
    Other,
}
#[test]
fn closed_and_lossy() {
    assert!(Closed::decode_exact(b"<Closed>Q</Closed>").is_err());
    assert!(Strict::decode_exact(b"<Strict kind='Q'/>").is_err());
    let input = b"<Q><payload/></Q>";
    assert!(matches!(Lossy::decode_exact(input), Ok(Lossy::Other)));
    assert_eq!(
        Lossy::decoder()
            .fidelity(Fidelity::Exact)
            .capture_exact(input)
            .unwrap()
            .to_bytes()
            .unwrap(),
        input
    );
}

#[test]
fn unknown_scalar_payload_and_collisions() {
    assert_eq!(
        Command::decode_exact(b"<Command type='new'>42</Command>").unwrap(),
        Command::Vendor("new".into())
    );
    assert!(Command::Vendor("set".into()).to_bytes().is_err());
    assert!(Mode::Unknown("Off".into()).to_bytes().is_err());
}

#[test]
fn detached_binding_limits_and_shadowing() {
    let limits = xml::Limits {
        attributes: 1,
        ..xml::Limits::default()
    };
    let input = b"<Body xmlns:x='urn:outer'><x:Extra id='1'/><auth>ok</auth></Body>";
    assert!(Body::decoder().limits(limits).capture_exact(input).is_err());
    let input = b"<Body xmlns:x='urn:outer'><x:Extra xmlns:x='urn:inner'/><auth>ok</auth></Body>";
    let body = Body::decoder().limits(limits).capture_exact(input).unwrap();
    assert_eq!(
        body.commands[0].element_name(),
        ("urn:inner", "Extra").into()
    );
    assert_eq!(
        body.commands[0].to_xml().unwrap(),
        "<x:Extra xmlns:x='urn:inner'/>"
    );
}

#[xml(name="Op",ns="urn:ops",tag=("urn:t","kind"),attribute)]
enum Namespaced {
    #[xml(name = "go")]
    Run,
}
#[test]
fn namespaced_selector() {
    let bytes = br#"<Op xmlns="urn:ops" xmlns:q="urn:t" q:kind="go"/>"#;
    let v = Namespaced::decode_exact(bytes).unwrap();
    assert!(Namespaced::decode_exact(&v.to_bytes().unwrap()).is_ok());
    assert!(Namespaced::decode_exact(br#"<Op xmlns="urn:ops" kind="go"/>"#).is_err());
}

#[xml(tag = "kind", attribute)]
enum Conflict {
    A {
        #[xml(attribute)]
        kind: String,
    },
}
#[test]
fn discriminator_is_reserved() {
    assert!(matches!(
        Conflict::decode_exact(b"<Conflict kind='A'/>"),
        Err(DecodeError::Ambiguous)
    ));
    assert!(Conflict::A { kind: "B".into() }.to_bytes().is_err());
}

#[test]
fn detached_budget_counts_escaped_inherited_declarations() {
    let uri = format!("urn:example:{}", "&amp;".repeat(32));
    let wire = format!("<Body xmlns:v='{uri}'><v:X/><v:Y/><auth>ok</auth></Body>");
    let copied = 2 * format!(" xmlns:v=\"{uri}\"").len();
    assert!(wire.len() < copied);
    let capture = |bytes| {
        Body::decoder()
            .limits(xml::Limits {
                bytes,
                ..xml::Limits::default()
            })
            .capture_exact(wire.as_bytes())
    };
    assert!(matches!(
        capture(copied - 1),
        Err(DecodeError::Xml(xml::Error {
            kind: xml::ErrorKind::Limit,
            ..
        }))
    ));
    let body = capture(copied).unwrap();
    assert_eq!(
        body.commands[0].to_xml().unwrap(),
        format!("<v:X xmlns:v=\"{uri}\"/>")
    );
}

#[test]
fn default_and_prefixed_namespace_copy_budgets_are_exact() {
    // A prefixed envelope can carry a separate default binding for its children.
    #[xml(ns = "urn:service", name = "Batch")]
    struct Qualified {
        #[xml(element)]
        entries: Vec<Open>,
    }
    let wire = br#"<s:Batch xmlns:s="urn:service" xmlns="urn:other"><A/><B/><C/></s:Batch>"#;
    let cost = 3 * br#" xmlns="urn:other" xmlns:s="urn:service""#.len();
    let decode = |bytes| {
        Qualified::decoder()
            .limits(xml::Limits {
                bytes,
                ..xml::Limits::default()
            })
            .decode_exact(wire)
    };
    assert!(decode(cost - 1).is_err());
    let batch = decode(cost).unwrap();
    assert_eq!(batch.entries.len(), 3);
    assert_eq!(batch.entries[1].element_name(), ("urn:other", "B").into());
}

#[test]
fn duplicate_output_labels_fail_before_emission_in_every_representation() {
    #[xml]
    enum Action {
        Stop,
        #[xml(name = "Stop")]
        Start,
        #[xml(ns = "urn:vendor", name = "Stop")]
        Vendor,
    }
    #[xml(text)]
    enum State {
        On,
        #[xml(name = "On")]
        Off,
    }
    #[xml(attribute, tag = "kind")]
    enum Task {
        Start,
        #[xml(name = "Start")]
        Stop,
    }

    for result in [
        Action::Start.to_bytes(),
        Action::Stop.to_bytes(),
        State::Off.to_bytes(),
        Task::Stop.to_bytes(),
    ] {
        assert_eq!(result, Err(xml::EncodeError::InvalidValue));
    }
    let wire = Action::Vendor.to_bytes().unwrap();
    assert!(matches!(Action::decode_exact(&wire), Ok(Action::Vendor)));
    assert!(matches!(
        Task::decode_exact(b"<Task kind='Start'/>"),
        Err(DecodeError::Ambiguous)
    ));
    let mut buf = b"existing".to_vec();
    assert!(
        xml::Encoder::new()
            .as_specified()
            .encode_into(&State::On, &mut buf)
            .is_err()
    );
    assert_eq!(buf, b"existing");
}

#[test]
fn fallback_cannot_impersonate_a_known_input_or_output() {
    #[xml]
    enum Control {
        #[xml(name = "Other")]
        Shutdown,
        #[xml(other)]
        Other,
    }
    #[xml]
    enum Raw {
        #[xml(other)]
        Other(RawElement),
        #[xw(name = "Wire")]
        Known,
    }
    #[xml(text)]
    enum Label {
        #[xw(name = "Wire")]
        Known,
        #[xml(other)]
        Other(String),
    }
    #[xml(attribute, tag = "id")]
    enum Tagged {
        #[xw(name = "Wire")]
        Known,
        #[xml(other)]
        Other(String),
    }
    let unknown = Control::decode_exact(b"<unrecognized/>").unwrap();
    assert_eq!(unknown.to_bytes(), Err(xml::EncodeError::InvalidValue));
    assert_eq!(Control::Shutdown.to_xml().unwrap(), "<Other/>");
    assert!(Raw::decode_exact(b"<Wire/>").unwrap().to_bytes().is_err());
    assert_eq!(Raw::Known.to_xml().unwrap(), "<Wire/>");
    for name in ["Known", "Wire"] {
        assert!(Label::Other(name.into()).to_bytes().is_err());
        assert!(Tagged::Other(name.into()).to_bytes().is_err());
    }
    assert_eq!(
        Label::Other("custom".into()).to_xml().unwrap(),
        "<Label>custom</Label>"
    );
    assert!(
        Raw::decode_exact(b"<Wire xmlns='urn:other'/>")
            .unwrap()
            .to_bytes()
            .is_ok()
    );
}

#[test]
fn preserved_labels_obey_directional_mapping_in_every_scalar_position() {
    #[xml(text)]
    enum Flag {
        #[xr(name = "legacy")]
        #[xw(name = "current")]
        Live,
        Off,
        #[xml(other)]
        Vendor(String),
    }
    #[xml(attribute, tag = "kind")]
    enum Switch {
        #[xr(name = "old")]
        #[xw(name = "new")]
        On,
    }
    #[xml]
    struct Frame<'a> {
        #[xml(attribute)]
        mode: Flag,
        state: Flag,
        #[xml(attribute, list)]
        flags: Vec<Flag>,
        #[xml(list)]
        history: Vec<Flag>,
        saved: xml::Preserved<'a, Flag>,
        switch: Switch,
    }
    let input = b"<Frame mode='legacy' flags='Off legacy'><state>legacy</state><history>legacy Off</history><saved>leg&#97;cy</saved><switch kind='old'/></Frame>";
    let frame = Frame::decoder()
        .fidelity(Fidelity::Preserved)
        .capture_exact(input)
        .unwrap();
    assert_eq!(frame.saved.raw().as_str(), "leg&#97;cy");
    let output = frame.to_xml().unwrap();
    assert_eq!(output.matches("current").count(), 5, "{output}");
    assert!(output.contains("kind=\"new\""));
    assert_eq!(
        frame
            .into_inner()
            .to_xml()
            .unwrap()
            .matches("current")
            .count(),
        5
    );
    let invalid = std::str::from_utf8(input)
        .unwrap()
        .replace("leg&#97;cy", "current");
    let frame = Frame::decode_exact(invalid.as_bytes()).unwrap();
    assert!(xml::Encoder::new().as_specified().to_vec(&frame).is_err());
}

#[test]
fn known_output_cannot_select_another_variants_input() {
    #[xml]
    enum Operation {
        #[xw(name = "B")]
        A,
        #[xw(name = "C")]
        B,
    }
    assert!(Operation::A.to_bytes().is_err());
    assert_eq!(Operation::B.to_xml().unwrap(), "<C/>");
}

#[test]
fn lossy_fallback_replay_cannot_restore_a_known_output_label() {
    #[xml(text)]
    enum Flag {
        #[xw(name = "Wire")]
        Known,
        #[xml(other)]
        Other,
    }
    #[xml(attribute, tag = "kind")]
    enum Tagged {
        #[xw(name = "Wire")]
        Known,
        #[xml(other)]
        Other,
    }
    #[xml]
    struct Batch<'a> {
        saved: xml::Preserved<'a, Flag>,
        flag: Flag,
        tagged: Tagged,
    }
    let input = b"<Batch><saved>Wire</saved><flag>Wire</flag><tagged kind='Wire'/></Batch>";
    let doc = Batch::decoder()
        .fidelity(Fidelity::Preserved)
        .capture_exact(input)
        .unwrap();
    let expected = r#"<Batch><saved>Other</saved><flag>Other</flag><tagged kind="Other"/></Batch>"#;
    assert_eq!(doc.to_xml().unwrap(), expected);
    assert_eq!(doc.into_inner().to_xml().unwrap(), expected);
}

#[test]
fn renamed_command_never_inherits_an_unknown_siblings_attributes() {
    #[xml]
    enum Cmd {
        #[xw(name = "Wire")]
        Known {
            #[xml(attribute)]
            id: u8,
        },
        Stable,
        #[xml(other)]
        Other,
    }
    #[xml]
    struct Batch {
        #[xml(element)]
        commands: Vec<Cmd>,
    }
    for count in [1, 10] {
        let input = format!(
            "<Batch>{}</Batch>",
            "<Known id='1'/><Stable/><Wire id='2'/><Stable/>".repeat(count)
        );
        let batch = Batch::decoder()
            .fidelity(Fidelity::Preserved)
            .capture_exact(input.as_bytes())
            .unwrap();
        let bytes = batch.to_bytes().unwrap();
        let doc = xml::Document::parse(&bytes).unwrap();
        let children = doc.root().children().collect::<Vec<_>>();
        assert_eq!(children.len(), count * 4);
        for pair in children.as_chunks::<4>().0 {
            assert_eq!(pair[0].name().local, "Wire");
            assert_eq!(pair[0].attribute("id").unwrap(), "1");
            assert_eq!(pair[1].name().local, "Stable");
            assert_eq!(pair[2].name().local, "Other");
            assert_eq!(pair[3].name().local, "Stable");
        }
    }
    let cmd = Cmd::decoder()
        .fidelity(Fidelity::Preserved)
        .capture_exact(b"<Wire id='2'/>")
        .unwrap();
    assert_eq!(cmd.to_xml().unwrap(), "<Other/>");
}
