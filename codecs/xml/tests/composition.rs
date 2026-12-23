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

#[test]
fn root_prefixes_cover_elements_and_attributes_once() {
    #[xml(ns = "urn:s")]
    #[derive(Debug, PartialEq)]
    struct Packet {
        #[xml(attribute, ns = "urn:d")]
        id: u8,

        #[xml(attribute)]
        flag: u8,

        #[xml(ns = "urn:d")]
        item: Vec<Item>,
    }
    #[xml(ns = "urn:d")]
    #[derive(Debug, PartialEq)]
    struct Item {
        #[xml(attribute, ns = "urn:d")]
        index: u8,

        #[xml(ns = "urn:v")]
        extra: Option<u8>,
    }
    let value = Packet {
        id: 1,
        flag: 2,
        item: vec![
            Item {
                index: 3,
                extra: None,
            },
            Item {
                index: 4,
                extra: Some(5),
            },
        ],
    };
    let encoder = xml::Encoder::new()
        .root_prefix("urn:s", "s")
        .unwrap()
        .prefix("urn:v", "v")
        .unwrap()
        .root_prefix("urn:d", "d")
        .unwrap();
    let expected = r#"<s:Packet xmlns:s="urn:s" xmlns:d="urn:d" d:id="1" flag="2"><d:item d:index="3"/><d:item d:index="4"><v:extra xmlns:v="urn:v">5</v:extra></d:item></s:Packet>"#;
    for _ in 0..2 {
        let wire = encoder.to_xml(&value).unwrap();
        assert_eq!(wire, expected);
        assert_eq!(Packet::decode_exact(wire.as_bytes()).unwrap(), value);
    }
}

#[test]
fn root_prefix_order_is_independent_of_lookup_order() {
    use std::fmt::Write;
    #[xml]
    struct Empty;
    #[xml(ns = "urn:2")]
    struct Record {
        #[xml(attribute, ns = "urn:3")]
        id: u8,
    }
    for count in [8, 9, 64] {
        let mut encoder = xml::Encoder::new();
        let mut declarations = String::new();
        for i in (0..count).rev() {
            encoder = encoder
                .root_prefix(&format!("urn:{i}"), &format!("p{i}"))
                .unwrap();
            write!(declarations, r#" xmlns:p{i}="urn:{i}""#).unwrap();
        }
        assert_eq!(
            encoder.to_xml(&Empty).unwrap(),
            format!("<Empty{declarations}/>")
        );
        let wire = encoder.to_xml(&Record { id: 7 }).unwrap();
        assert_eq!(wire, format!(r#"<p2:Record{declarations} p3:id="7"/>"#));
        assert_eq!(Record::decode_exact(wire.as_bytes()).unwrap().id, 7);
    }
}

#[test]
fn root_prefixes_share_validation_and_reserve_generated_names() {
    use xml::{EncodeError, Encoder};
    #[xml(ns = "urn:r")]
    struct Record {
        #[xml(attribute, ns = "urn:a")]
        id: u8,
    }
    let local = Encoder::new().prefix("u", "p").unwrap();
    let root = Encoder::new().root_prefix("u", "p").unwrap();
    for (uri, prefix) in [
        ("u", "p"),
        ("v", "p"),
        ("u", "q"),
        ("", "q"),
        ("v", ""),
        ("v", "XmlBad"),
        ("v", "a:b"),
        ("bad\0", "q"),
    ] {
        assert_eq!(
            local.clone().root_prefix(uri, prefix),
            Err(EncodeError::InvalidValue)
        );
        assert_eq!(
            root.clone().prefix(uri, prefix),
            Err(EncodeError::InvalidValue)
        );
        assert_eq!(
            root.clone().root_prefix(uri, prefix),
            Err(EncodeError::InvalidValue)
        );
    }
    let wire = Encoder::new()
        .root_prefix("x&y", "n")
        .unwrap()
        .root_prefix("unused", "a1")
        .unwrap()
        .to_xml(&Record { id: 1 })
        .unwrap();
    assert_eq!(
        wire,
        r#"<n_:Record xmlns:n="x&amp;y" xmlns:a1="unused" xmlns:n_="urn:r" xmlns:a1_="urn:a" a1_:id="1"/>"#
    );
    assert_eq!(Record::decode_exact(wire.as_bytes()).unwrap().id, 1);
}

#[test]
fn root_prefixes_reject_replaced_roots_and_roll_back() {
    let encoder = xml::Encoder::new()
        .root_prefix("urn:x", "x")
        .unwrap()
        .declaration(true);
    let mut out = vec![7];
    let raw = Operation::decode_exact(b"<Extra/>").unwrap();
    let state = |result| {
        assert!(matches!(result, Err(xml::EncodeError::Xml(e)) if e.kind == xml::ErrorKind::State));
    };
    state(encoder.encode_into(&raw, &mut out));
    for mode in [Fidelity::Semantic, Fidelity::Preserved, Fidelity::Exact] {
        let captured = Secret::decoder()
            .fidelity(mode)
            .capture_exact(b"<Secret><vendor/></Secret>")
            .unwrap();
        state(encoder.encode_into(&captured, &mut out));
    }
    assert_eq!(out, [7]);
    let ordinary = Secret::capture_exact(b"<Secret/>").unwrap();
    assert!(
        encoder
            .to_xml(&ordinary)
            .unwrap()
            .ends_with(r#"<Secret xmlns:x="urn:x"/>"#)
    );
}

#[test]
fn restored_children_can_shadow_root_prefixes() {
    #[xml(fidelity=Fidelity::Preserved)]
    struct Child {
        #[xml(attribute, write_only, ns = "urn:other", default = 1)]
        id: u8,

        #[xml(write_only, ns = "urn:new", default = 2)]
        added: u8,
    }
    #[xml(write_only)]
    struct Outer<T> {
        #[xml(element)]
        child: T,

        #[xml(ns = "urn:new")]
        after: u8,
    }
    let child = Child::capture_exact(br#"<Child xmlns:d="urn:old"/>"#).unwrap();
    let encoder = xml::Encoder::new()
        .root_prefix("urn:new", "d")
        .unwrap()
        .root_prefix("urn:unused", "a1")
        .unwrap();
    let wire = encoder.to_xml(&Outer { child, after: 3 }).unwrap();
    assert_eq!(wire.matches("xmlns:a1=").count(), 1);
    let doc = xml::Document::parse(wire.as_bytes()).unwrap();
    let root = doc.root();
    assert_eq!(
        root.child("Child")
            .unwrap()
            .child(("urn:new", "added"))
            .unwrap()
            .text()
            .unwrap(),
        "2"
    );
    assert_eq!(
        root.child(("urn:new", "after")).unwrap().text().unwrap(),
        "3"
    );
}

#[test]
fn root_bindings_resume_only_after_the_restored_scope() {
    use xml::{ElementWriter, EncodeError, XmlEncode};
    #[xml(write_only)]
    struct Outer {
        #[xml(name = "Child")]
        child: Append,

        #[xml(ns = "urn:new")]
        after: u8,
    }
    #[xml(write_only)]
    struct Extra {
        #[xml(attribute, ns = "urn:new")]
        id: u8,
    }
    struct Append(Operation);
    impl XmlEncode for Append {
        fn xml_encode(&self, out: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
            self.0.xml_encode(out)?;
            out.element("extra", &Extra { id: 1 })?;
            out.value(("urn:new", "added"), &2u8)
        }
    }
    let child = Operation::decode_exact(br#"<Child xmlns:d="urn:old"/>"#).unwrap();
    let encoder = xml::Encoder::new().root_prefix("urn:new", "d").unwrap();
    let wire = encoder
        .to_xml(&Outer {
            child: Append(child),
            after: 3,
        })
        .unwrap();
    let doc = xml::Document::parse(wire.as_bytes()).unwrap();
    let child = doc.root().child("Child").unwrap();
    assert_eq!(
        child
            .child("extra")
            .unwrap()
            .attribute(("urn:new", "id"))
            .unwrap(),
        "1"
    );
    assert_eq!(
        child.child(("urn:new", "added")).unwrap().text().unwrap(),
        "2"
    );
    assert!(wire.ends_with("<d:after>3</d:after></Outer>"));
}
