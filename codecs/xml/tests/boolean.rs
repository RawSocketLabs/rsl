//! Field-level boolean wire contracts.
#![cfg(feature = "derive")]
use xml::{Boolean, DecodeError, Decoder, Encoder, Fidelity, ValueError, xml};

#[xml]
#[derive(Debug, PartialEq)]
struct Status {
    #[xml(attribute, boolean = Boolean::Numeric)]
    ready: bool,

    #[xml(boolean = Boolean::NonZero)]
    active: bool,

    #[xml(boolean = Boolean::NonZero)]
    #[xw(boolean = Boolean::Text)]
    enabled: Option<bool>,

    visible: bool,
}

const SOURCE: &[u8] =
    br#"<Status ready="1"><active>-2</active><enabled>-2</enabled><visible>0</visible></Status>"#;

#[test]
fn field_settings_override_document_preferences() {
    let status = Status::decode_exact(SOURCE).unwrap();
    assert_eq!(
        status,
        Status {
            ready: true,
            active: true,
            enabled: Some(true),
            visible: false
        }
    );
    for numeric in [false, true] {
        let e = Encoder::new().numeric_booleans(numeric);
        let visible = if numeric { "0" } else { "false" };
        let expected = format!(
            r#"<Status ready="1"><active>1</active><enabled>true</enabled><visible>{visible}</visible></Status>"#
        );
        assert_eq!(e.to_xml(&status).unwrap(), expected);
        assert_eq!(e.as_specified().to_xml(&status).unwrap(), expected);
    }
    let absent = Status::decode_exact(
        br#"<Status ready="0"><active>0</active><visible>true</visible></Status>"#,
    )
    .unwrap();
    assert_eq!(absent.enabled, None);
    assert!(!absent.to_xml().unwrap().contains("enabled"));
}

#[test]
fn preserved_remaps_only_directional_values() {
    let capture = |fidelity| {
        Status::decoder()
            .fidelity(fidelity)
            .capture_exact(SOURCE)
            .unwrap()
    };
    assert_eq!(capture(Fidelity::Exact).to_bytes().unwrap(), SOURCE);
    assert_eq!(
        capture(Fidelity::Semantic).to_bytes().unwrap(),
        Status::decode_exact(SOURCE).unwrap().to_bytes().unwrap()
    );
    let kept = capture(Fidelity::Preserved).to_xml().unwrap();
    assert!(
        kept.contains("<active>-2</active><enabled>true</enabled>"),
        "{kept}"
    );
}

#[test]
fn complete_tokens_and_arbitrary_magnitudes() {
    #[xml]
    #[derive(Debug, PartialEq)]
    struct Flag(#[xml(boolean=Boolean::NonZero)] bool);
    let parse = |v: &str| xml::from_str::<Flag>(&format!("<Flag>{v}</Flag>"));
    for (token, expected) in [
        ("-0", false),
        ("+000", false),
        ("  -002\t", true),
        ("2", true),
        ("+1", true),
        ("&#49;", true),
    ] {
        let value = parse(token).unwrap();
        assert_eq!(value.0, expected);
        assert_eq!(
            value.to_xml().unwrap(),
            if expected {
                "<Flag>1</Flag>"
            } else {
                "<Flag>0</Flag>"
            }
        );
    }
    for token in [
        "", "+", "-", "--2", "1x", "1.0", "１", "1 2", "true", "False", "\u{a0}1",
    ] {
        assert_eq!(
            parse(token),
            Err(DecodeError::Value(ValueError::Invalid)),
            "{token}"
        );
    }
    let digits = "9".repeat(65536);
    assert_eq!(parse(&digits).unwrap(), Flag(true));
    assert!(parse(&format!("{digits}x")).is_err());
}

#[test]
fn strict_modes_and_one_way_overrides() {
    #[xml]
    struct Flags {
        #[xml(attribute,boolean=Boolean::Text)]
        text: bool,

        #[xml(boolean=Boolean::Numeric,cdata)]
        number: bool,

        #[xr(boolean=Boolean::NonZero)]
        input: bool,

        #[xw(boolean=Boolean::Numeric)]
        output: Option<bool>,
    }
    let source = r#"<Flags text=" false "><number> 1 </number><input>-3</input><output>true</output></Flags>"#;
    let value = xml::from_str::<Flags>(source).unwrap();
    assert_eq!(
        value.to_xml().unwrap(),
        r#"<Flags text="false"><number><![CDATA[1]]></number><input>true</input><output>1</output></Flags>"#
    );
    for token in ["True", "1", "0", "FALSE"] {
        assert!(xml::from_str::<Flags>(&source.replace(" false ", token)).is_err());
    }
    for token in ["true", "false", "-1", "01", "2"] {
        assert!(xml::from_str::<Flags>(&source.replace(" 1 ", token)).is_err());
    }
    assert!(xml::from_str::<Flags>(&source.replace("true", "-1")).is_err());
}

#[test]
fn lists_repeated_children_and_wrapped_arrays() {
    #[xml]
    #[derive(Debug, PartialEq)]
    struct Packet {
        #[xml(attribute,list,boolean=Boolean::NonZero)]
        #[xw(boolean=Boolean::Text)]
        flags: Vec<bool>,

        #[xml(list(separator=","),chunk_size=2,boolean=Boolean::NonZero)]
        #[xw(boolean=Boolean::Numeric)]
        group: Vec<bool>,

        #[xml(boolean=Boolean::Numeric)]
        bit: Vec<bool>,

        #[xml(wrapped,item="b",boolean=Boolean::Text)]
        bits: [bool; 2],
    }
    let input=br#"<Packet flags="-1 0"><group>2,0</group><group>-1</group><bit>1</bit><bit>0</bit><bits><b>false</b><b>true</b></bits></Packet>"#;
    let bits = Packet::decoder()
        .fidelity(Fidelity::Preserved)
        .capture_exact(input)
        .unwrap();
    assert_eq!(bits.flags, [true, false]);
    assert_eq!(bits.group, [true, false, true]);
    assert_eq!(bits.bit, [true, false]);
    assert_eq!(bits.bits, [false, true]);
    let wire = Encoder::new().numeric_booleans(true).to_xml(&bits).unwrap();
    assert!(wire.contains(r#"flags="true false""#), "{wire}");
    assert!(
        wire.contains("<group>1,0</group><group>1</group>"),
        "{wire}"
    );
    assert!(
        wire.contains("<bits><b>false</b><b>true</b></bits>"),
        "{wire}"
    );
    assert!(
        bits.into_inner()
            .to_xml()
            .unwrap()
            .contains("<bit>1</bit><bit>0</bit>")
    );
}

#[test]
fn incremental_text_and_attribute_replay() {
    #[xml]
    struct Row {
        #[xml(attribute,boolean=Boolean::NonZero)]
        #[xw(boolean=Boolean::Numeric)]
        enabled: bool,

        #[xml(text,boolean=Boolean::NonZero)]
        #[xw(boolean=Boolean::Text)]
        value: bool,
    }
    let row = br#"<Row enabled="-1">+000</Row>"#;
    let expected = r#"<Row enabled="1">false</Row>"#;
    let kept = Row::decoder()
        .fidelity(Fidelity::Preserved)
        .capture_exact(row)
        .unwrap();
    assert_eq!(kept.to_xml().unwrap(), expected);
    let mut input = Decoder::default()
        .records::<Row>()
        .under(["Rows"])
        .build()
        .unwrap();
    let mut output = Encoder::new()
        .numeric_booleans(true)
        .records::<Row>()
        .under(["Rows"])
        .build()
        .unwrap();
    let mut out = Vec::new();
    for chunk in [b"<Rows>".as_slice(), row, b"</Rows>"] {
        input.receive(chunk).unwrap();
        while let Some(value) = input.next_owned().unwrap() {
            output.encode_into(&value, &mut out).unwrap();
        }
    }
    assert_eq!(input.finish().unwrap().records, 1);
    output.finish_into(&mut out).unwrap();
    assert_eq!(out, format!("<Rows>{expected}</Rows>").as_bytes());
}

#[test]
fn directional_input_overrides_and_normalized_list_tokens() {
    #[xml]
    struct Switches {
        #[xml(text,list,boolean=Boolean::Text)]
        #[xr(boolean=Boolean::NonZero)]
        flags: Vec<bool>,
    }
    let input = b"<Switches>+1&#x20;-0 -02</Switches>";
    let saved = Switches::decoder()
        .fidelity(Fidelity::Preserved)
        .capture_exact(input)
        .unwrap();
    assert_eq!(saved.flags, [true, false, true]);
    assert_eq!(
        saved.to_xml().unwrap(),
        "<Switches>true false true</Switches>"
    );
    assert!(Switches::decode_exact(b"<Switches>1 2x</Switches>").is_err());
}

#[test]
fn output_only_list_remaps_preserved_attributes() {
    #[xml]
    struct Group {
        #[xml(attribute, list)]
        #[xw(boolean=Boolean::Numeric)]
        flags: Option<Vec<bool>>,
    }
    let saved = Group::decoder()
        .fidelity(Fidelity::Preserved)
        .capture_exact(br#"<Group flags="1 false true 0"/>"#)
        .unwrap();
    assert_eq!(saved.to_xml().unwrap(), r#"<Group flags="1 0 1 0"/>"#);
}

#[test]
fn generated_boolean_locals_do_not_shadow_caller_constants() {
    #[allow(non_upper_case_globals, reason = "Simulate a caller's constant")]
    const value: bool = true;
    #[xml(read_only)]
    struct Single(#[xml(boolean = Boolean::Numeric)] bool);
    assert_ne!(
        Single::decode_exact(b"<Single>0</Single>").unwrap().0,
        value
    );
}

#[test]
fn generated_boolean_list_locals_do_not_shadow_caller_constants() {
    #[allow(non_upper_case_globals, reason = "Simulate a caller's constant")]
    const raw: &[u8] = b"<Sample>0 1</Sample>";
    #[xml(read_only)]
    struct Sample(#[xml(list,boolean = Boolean::Numeric)] Vec<bool>);
    assert_eq!(Sample::decode_exact(raw).unwrap().0, [false, true]);
}
