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
