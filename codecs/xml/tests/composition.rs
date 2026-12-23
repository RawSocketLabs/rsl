//! Cross-feature regressions from the public API review.
#![cfg(feature = "derive")]
use xml::{DecodeError, Decoder, ExtensionPolicy, Fidelity, RawElement, xml};

#[xml]
enum Operation {
    Ping,
    #[xml(other)]
    Vendor(RawElement),
}

#[xml]
struct Body {
    #[xml(element)]
    commands: Vec<Operation>,
    auth: Option<String>,
}

#[test]
fn reserved_sibling_cannot_become_a_command() {
    let op = Operation::decode_exact(b"<auth>vendor</auth>").unwrap();
    assert!(
        Body {
            commands: vec![op],
            auth: None
        }
        .to_bytes()
        .is_err()
    );
    let safe = Body::decode_exact(b"<Body><Ping/><Ping/><auth>ok</auth></Body>").unwrap();
    assert_eq!(safe.commands.len(), 2);
    assert!(safe.to_bytes().is_ok());
}

#[xml(extensions=ExtensionPolicy::Preserve)]
struct Secret {
    #[xml(skip)]
    password: String,
    #[xml(skip, attribute)]
    token: String,
}
#[test]
fn skipped_names_do_not_enter_extension_index() {
    let input = b"<Secret token='s'><password>secret</password><vendor/></Secret>";
    let d = Secret::capture_exact(input).unwrap();
    assert_eq!(d.password, "");
    assert_eq!(d.token, "");
    assert_eq!(d.extensions().len(), 1);
    assert_eq!(d.to_xml().unwrap(), "<Secret><vendor/></Secret>");
    let exact = Secret::decoder()
        .fidelity(Fidelity::Exact)
        .capture_exact(input)
        .unwrap();
    assert_eq!(exact.extensions().len(), 1);
    assert_eq!(exact.to_bytes().unwrap(), input);
    assert!(Secret::capture_exact(b"<Secret><password><x></password></Secret>").is_err());
}

#[xml(text,fidelity=Fidelity::Exact)]
enum Mode {
    Active,
}
#[xml]
struct Status {
    #[xml(attribute)]
    mode: Mode,
}
#[test]
fn scalar_fidelity_reaches_the_document() {
    let input = b"<Status mode='Active'/>";
    assert!(matches!(
        Status::decode_exact(input),
        Err(DecodeError::PolicyConflict)
    ));
    assert_eq!(
        Status::capture_exact(input).unwrap().as_bytes().unwrap(),
        input
    );
    assert!(
        Status::decoder()
            .fidelity(Fidelity::Semantic)
            .decode_exact(input)
            .is_ok()
    );
}

#[xml]
struct Ping;
#[xml]
struct Reset;

#[test]
fn speculative_type_mismatch_is_retryable() {
    let mut s = Decoder::default().stream();
    s.receive(b"<Ping/>").unwrap();
    assert!(s.peek::<Reset>().is_err());
    assert_eq!(s.remaining(), b"<Ping/>");
    assert!(s.next_owned::<Ping>().unwrap().is_some());
    s.finish().unwrap();
}

#[test]
fn built_decoder_infers_its_target() {
    let d = Ping::decoder().build().unwrap();
    let _message = d.decode_exact(b"<Ping/>").unwrap();
    let _reply = d.capture_exact(b"<Ping/>").unwrap();
}

#[test]
fn empty_self_named_sibling_still_reserves_its_name() {
    #[xml]
    struct Dynamic {
        #[xml(element)]
        commands: Vec<Operation>,
        #[xml(element)]
        reset: Option<Reset>,
    }
    let op = Operation::decode_exact(b"<Reset/>").unwrap();
    assert!(
        Dynamic {
            commands: vec![op],
            reset: None
        }
        .to_bytes()
        .is_err()
    );
    assert!(
        Dynamic {
            commands: vec![Operation::Ping],
            reset: Some(Reset)
        }
        .to_bytes()
        .is_ok()
    );
}

#[test]
fn flattened_skips_reserve_names_even_against_a_catch_all() {
    #[xml]
    struct Envelope {
        #[xml(flatten)]
        secret: Secret,
        #[xml(element)]
        commands: Vec<Operation>,
    }
    let input = b"<Envelope token='s'><password>secret</password><Ping/></Envelope>";
    let value = Envelope::decoder()
        .fidelity(Fidelity::Preserved)
        .extensions(ExtensionPolicy::Deny)
        .capture_exact(input)
        .unwrap();
    assert_eq!(value.commands.len(), 1);
    assert!(value.extensions().is_empty());
    assert_eq!(value.to_xml().unwrap(), "<Envelope><Ping/></Envelope>");
    let mut value = value.into_inner();
    value
        .commands
        .push(Operation::decode_exact(b"<password/>").unwrap());
    assert!(value.to_bytes().is_err());
}

#[test]
fn scalar_policy_applies_only_to_present_values_and_fidelity() {
    #[xml(text,extensions=ExtensionPolicy::Preserve)]
    enum State {
        Active,
    }
    #[xml]
    struct Values {
        #[xml(attribute)]
        mode: Option<Mode>,
        #[xml(attribute, list)]
        states: Vec<State>,
        #[xml(list)]
        modes: Vec<Mode>,
    }
    #[xml]
    struct Content {
        #[xml(text)]
        mode: Mode,
    }
    assert!(Values::decode_exact(b"<Values states='Active'/>").is_ok());
    let input = b"<Values states='Active'><modes>Active Active</modes></Values>";
    assert!(matches!(
        Values::decode_exact(input),
        Err(DecodeError::PolicyConflict)
    ));
    assert_eq!(
        Values::capture_exact(input).unwrap().as_bytes().unwrap(),
        input
    );
    assert!(matches!(
        Content::decode_exact(b"<Content>Active</Content>"),
        Err(DecodeError::PolicyConflict)
    ));
}

#[test]
fn malformed_frame_remains_terminal_even_when_probed_as_another_type() {
    let mut stream = Ping::decoder().build().unwrap().untyped_stream();
    stream.receive(b"<Ping><bad></wrong></Ping>").unwrap();
    assert!(matches!(stream.peek::<Reset>(), Err(DecodeError::Xml(_))));
    assert!(matches!(
        stream.receive(b"<Reset/>"),
        Err(DecodeError::Xml(_))
    ));
}

#[test]
fn inferred_pascal_collisions_still_fail_before_output() {
    #[xml(rename_all = xml::Case::Pascal)]
    struct Record {
        foo_bar: u8,
        foo_bar_: u8,
    }
    let record = Record {
        foo_bar: 1,
        foo_bar_: 2,
    };
    assert!(record.to_bytes().is_err());
}

#[test]
fn configured_prefixes_survive_intervening_namespaces() {
    #[xml(ns = "urn:b")]
    struct Inner {
        #[xml(ns = "urn:a")]
        key: String,
    }
    #[xml(ns = "urn:a")]
    struct Root {
        #[xml(ns = "urn:b")]
        inner: Inner,
    }
    let value = Root {
        inner: Inner { key: "ok".into() },
    };
    let enc = xml::Encoder::new().prefix("urn:a", "n").unwrap();
    let output = enc.to_xml(&value).unwrap();
    assert_eq!(
        output,
        r#"<n:Root xmlns:n="urn:a"><n_:inner xmlns:n_="urn:b"><n:key>ok</n:key></n_:inner></n:Root>"#
    );
    assert_eq!(
        Root::decode_exact(output.as_bytes()).unwrap().inner.key,
        "ok"
    );
}

#[test]
fn configured_prefix_lookup_preserves_spelling_and_generated_collisions() {
    #[xml(ns = "urn:7")]
    struct Record {
        #[xml(attribute, ns = "urn:other")]
        id: u8,

        #[xml(attribute, ns = "urn:7")]
        same: u8,

        #[xml(attribute, ns = "urn:2")]
        a: u8,

        #[xml(attribute, ns = "urn:2")]
        b: u8,

        #[xml(ns = "urn:7")]
        child: u8,
    }
    let value = Record {
        id: 1,
        same: 2,
        a: 3,
        b: 4,
        child: 5,
    };
    for count in [8, 9, 64] {
        let mut encoder = xml::Encoder::new().prefix("urn:0", "a1").unwrap();
        for i in (1..count).rev() {
            encoder = encoder
                .prefix(&format!("urn:{i}"), &format!("p{i}"))
                .unwrap();
        }
        let output = encoder.to_xml(&value).unwrap();
        assert_eq!(
            output,
            r#"<p7:Record xmlns:p7="urn:7" xmlns:a1_="urn:other" a1_:id="1" p7:same="2" xmlns:p2="urn:2" p2:a="3" p2:b="4"><p7:child>5</p7:child></p7:Record>"#
        );
        assert_eq!(Record::decode_exact(output.as_bytes()).unwrap().child, 5);
    }
}
