//! Downstream use of the XML attribute macro.
#![cfg(feature = "derive")]
use std::borrow::Cow;
use xml::{Case, Config, xml};

const NS: &str = "urn:device";
const DEVICE: Config = Config::new().namespace(NS).rename_all(Case::Pascal);

#[xml(config=DEVICE)]
#[derive(Debug, PartialEq)]
struct Device<'a> {
    model: Cow<'a, str>,
    #[xml(attribute)]
    id: u32,
    serial_number: Option<&'a str>,
    #[xml(name = "Channel")]
    channels: Vec<u16>,
    #[xml(ns = "")]
    note: Option<String>,
    #[xml(skip)]
    cached: bool,
}

#[test]
fn named_fields() {
    let input=br#"<Device xmlns="urn:device" id="3"><Channel>1</Channel><Unknown/><Model>A&amp;B</Model><Channel>2</Channel><SerialNumber>abc</SerialNumber><Note xmlns="">hi</Note></Device>"#;
    let d = Device::decode_exact(input).unwrap();
    assert_eq!(
        d,
        Device::builder()
            .model("A&B".into())
            .id(3)
            .serial_number(Some("abc"))
            .channels(vec![1, 2])
            .note(Some("hi".into()))
            .build()
            .unwrap()
    );
    let bytes = d.to_bytes().unwrap();
    assert_eq!(Device::decode_exact(&bytes).unwrap(), d);
    assert_eq!(Device::builder().id(1).build().unwrap_err().0, "model");
}

#[xml(config=DEVICE)]
#[derive(Debug, PartialEq)]
enum Command {
    Reboot,
    SetChannel(u16),
    SetName { name: String },
}

#[xml(ns="urn:soap",rename_all=Case::Pascal)]
#[derive(Debug, PartialEq)]
struct Envelope<T> {
    #[xml(wrapped)]
    body: T,
}

#[test]
fn envelope() {
    for body in [
        Command::Reboot,
        Command::SetChannel(42),
        Command::SetName {
            name: "radio".into(),
        },
    ] {
        let env = Envelope::builder().body(body).build().unwrap();
        let bytes = env.to_bytes().unwrap();
        assert_eq!(Envelope::<Command>::decode_exact(&bytes).unwrap(), env);
    }
    let xml=br#"<Envelope xmlns="urn:soap"><Body><d:SetChannel xmlns:d="urn:device">42</d:SetChannel></Body></Envelope>"#;
    assert_eq!(
        Envelope::<Command>::decode_exact(xml).unwrap().body,
        Command::SetChannel(42)
    );
}

#[xml]
struct Ping;
#[xml]
struct Port(u16);
#[xml(read_only, no_builder)]
struct Input {
    v: u16,
}
#[xml(write_only)]
struct Output {
    v: u16,
}

#[test]
fn basic_forms() {
    assert_eq!(Ping.to_xml().unwrap(), "<Ping/>");
    assert_eq!(Port::decode_exact(b"<Port>42</Port>").unwrap().0, 42);
    assert_eq!(
        Input::decode_exact(b"<Input><v>7</v></Input>").unwrap().v,
        7
    );
    assert_eq!(
        Output { v: 7 }.to_xml().unwrap(),
        "<Output><v>7</v></Output>"
    );
}

#[derive(Default)]
struct Local;

#[xml]
struct Direction<T> {
    #[xml(skip)]
    local: T,
    #[xml(read_only)]
    revision: Option<u8>,
    #[xml(write_only, default = 9)]
    token: u8,
    #[xr(name = "in")]
    #[xw(name = "out")]
    value: u16,
}

#[test]
fn directional_mapping_and_skipped_generic() {
    let d = Direction::<Local>::decode_exact(
        b"<Direction><revision>2</revision><in>4</in></Direction>",
    )
    .unwrap();
    assert_eq!(d.token, 9);
    assert_eq!(d.revision, Some(2));
    assert_eq!(
        d.to_xml().unwrap(),
        "<Direction><token>9</token><out>4</out></Direction>"
    );
    let _: Local = Direction::<Local>::builder()
        .value(1)
        .build()
        .unwrap()
        .local;
}

#[xml]
#[derive(Debug, PartialEq)]
struct Defaults {
    #[xml(default=Some(7),attribute)]
    a: Option<u8>,
    #[xml(default=vec![1,2])]
    b: Vec<u8>,
}

#[test]
fn defaults_and_unknowns() {
    let d = Defaults::decode_exact(b"<Defaults/>").unwrap();
    assert_eq!(d, Defaults::builder().build().unwrap());
    assert_eq!(d.a, Some(7));
    assert_eq!(d.b, [1, 2]);
    assert!(Ping::decode_exact(b"<Ping><Extra/></Ping>").is_ok());
    assert!(Ping::decode_exact(b"<Ping>unexpected</Ping>").is_err());
    assert!(Input::decode_exact(b"<Input><v>1</v><v>2</v></Input>").is_err());
}

#[test]
fn ambiguous_mappings() {
    #[xml(read_only)]
    struct Collision {
        #[xml(attribute, name = "x")]
        _a: u8,
        #[xml(attribute, name = "x")]
        _b: u8,
    }
    #[xml]
    struct Bad {
        command: Command,
    }
    assert!(matches!(
        Collision::decode_exact(br#"<Collision x="1"/>"#),
        Err(xml::DecodeError::Ambiguous)
    ));
    assert!(
        Bad {
            command: Command::Reboot
        }
        .to_bytes()
        .is_err()
    );
}

#[xml]
#[derive(Debug, PartialEq)]
struct Batch {
    #[xml(wrapped)]
    commands: Vec<Command>,
}

#[test]
fn one_wrapper_for_many_commands() {
    let batch = Batch {
        commands: vec![Command::Reboot, Command::SetChannel(4)],
    };
    let output = batch.to_xml().unwrap();
    assert_eq!(output.matches("<commands>").count(), 1);
    assert_eq!(Batch::decode_exact(output.as_bytes()).unwrap(), batch);
    assert!(Batch::decode_exact(b"<Batch><commands/><commands/></Batch>").is_err());
    assert_eq!(
        Batch::builder().build().unwrap().to_xml().unwrap(),
        "<Batch><commands/></Batch>"
    );
}

#[test]
fn nested_identity_and_scalar_text() {
    #[xml]
    struct Message<'a> {
        #[xml(attribute)]
        code: u8,
        #[xml(text)]
        body: &'a str,
    }
    #[xml]
    struct Records<'a> {
        #[xml(element)]
        entries: Vec<Message<'a>>,
    }
    let bytes = br#"<Records><Message code="3">X</Message></Records>"#;
    let r = Records::decode_exact(bytes).unwrap();
    assert_eq!(r.entries[0].body, "X");
    assert_eq!(r.to_bytes().unwrap(), bytes);
}

#[test]
fn string_decoding_borrows_and_checks_the_entire_document() {
    #[allow(
        non_upper_case_globals,
        reason = "Exercise macro hygiene with a caller constant"
    )]
    const text: &str = "\u{feff}<Text>測試</Text>";
    #[xml(read_only)]
    #[derive(Debug, PartialEq)]
    struct Text<'a>(Cow<'a, str>);

    let input = text;
    let Text(value) = xml::from_str(input).unwrap();
    assert!(matches!(value, Cow::Borrowed("測試")));
    assert_eq!(value.as_ptr(), input[9..].as_ptr());
    assert_eq!(
        xml::from_str::<Text>("<Text>a&amp;b</Text>").unwrap().0,
        "a&b"
    );
    for input in [
        "",
        "<Text>",
        "<Text></Other>",
        "<Text/><Text/>",
        "<Text/>junk",
        "<Text>&bad;</Text>",
    ] {
        let result = xml::from_str::<Text>(input);
        assert!(result.is_err(), "{input}");
        assert_eq!(result, Text::decode_exact(input.as_bytes()));
    }
    for ch in ['\0', '\u{b}', '\u{fffe}', '\u{ffff}'] {
        for offset in 254..=257 {
            let input = format!("<Text>測{}{ch}</Text>", "x".repeat(offset - 9));
            let error = xml::from_str::<Text>(&input).unwrap_err();
            assert_eq!(
                error,
                xml::DecodeError::Xml(xml::Error {
                    kind: xml::ErrorKind::Character,
                    offset
                })
            );
        }
    }
}
