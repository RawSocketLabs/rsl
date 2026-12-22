//! Composition of named records sharing a start tag and a child stream.
#![cfg(feature = "derive")]
use xml::{Case, DecodeError, xml};

#[xml]
#[derive(Debug, PartialEq)]
struct Identity<'a> {
    #[xml(attribute)]
    id: &'a str,
    #[xml(name = "Tag")]
    tags: Vec<u16>,
}

#[xml]
#[derive(Debug, PartialEq)]
struct Metadata<'a> {
    #[xml(flatten)]
    identity: Identity<'a>,
    #[xml(attribute, list)]
    flags: Vec<u8>,
    #[xml(list, chunk_size = 2)]
    samples: Vec<u16>,
}

#[xml(ns="urn:service",rename_all=Case::Pascal)]
#[derive(Debug, PartialEq)]
struct Request<'a, T> {
    action: &'a str,
    #[xml(flatten)]
    meta: T,
    #[xml(attribute)]
    sequence: u32,
    payload: Option<String>,
}

#[test]
fn recursive_interleaved() {
    let input=br#"<s:Request xmlns:s="urn:service" sequence="3" flags="1 2" id="rx"><Tag>1</Tag><samples>11 12</samples><s:Action>start</s:Action><vendor/><Tag>2</Tag><s:Payload>a&amp;b</s:Payload><samples>13</samples></s:Request>"#;
    let r = Request::<Metadata>::decode_exact(input).unwrap();
    assert!(input.as_ptr_range().contains(&r.meta.identity.id.as_ptr()));
    assert_eq!(r.meta.identity.tags, [1, 2]);
    assert_eq!(r.meta.samples, [11, 12, 13]);
    let output = r.to_xml().unwrap();
    assert_eq!(
        output,
        r#"<n:Request xmlns:n="urn:service" id="rx" flags="1 2" sequence="3"><n:Action xmlns:n="urn:service">start</n:Action><Tag>1</Tag><Tag>2</Tag><samples>11 12</samples><samples>13</samples><n:Payload xmlns:n="urn:service">a&amp;b</n:Payload></n:Request>"#
    );
    assert_eq!(
        Request::<Metadata>::decode_exact(output.as_bytes()).unwrap(),
        r
    );
}

#[xml]
#[derive(Debug, PartialEq)]
struct Stamp {
    #[xml(attribute)]
    seq: u16,
    #[xml(default = 7)]
    time: u32,
}

#[xml]
#[derive(Debug, PartialEq)]
enum Command {
    Run {
        #[xml(flatten)]
        stamp: Stamp,
        mode: u8,
    },
    Stop,
}

#[xml]
#[derive(Debug, PartialEq)]
struct Envelope {
    #[xml(wrapped)]
    body: Command,
    #[xml(flatten)]
    outer: Stamp,
}

#[test]
fn wrapper_and_variant_keep_separate_scopes() {
    let input=br#"<Envelope seq="1"><body><Run seq="2"><mode>3</mode></Run></body><time>99</time></Envelope>"#;
    let e = Envelope::decode_exact(input).unwrap();
    assert_eq!(e.outer, Stamp { seq: 1, time: 99 });
    assert_eq!(
        e.body,
        Command::Run {
            stamp: Stamp { seq: 2, time: 7 },
            mode: 3
        }
    );
    assert_eq!(Envelope::decode_exact(&e.to_bytes().unwrap()).unwrap(), e);
}

#[test]
fn conflicts_and_missing_fields() {
    #[xml]
    struct Attr {
        #[xml(flatten)]
        stamp: Stamp,
        #[xml(attribute)]
        seq: u16,
    }
    #[xml]
    struct Child {
        #[xml(flatten)]
        stamp: Stamp,
        time: u32,
    }
    assert!(matches!(
        Attr::decode_exact(br#"<Attr seq="1"/>"#),
        Err(DecodeError::Ambiguous)
    ));
    assert!(
        Attr {
            stamp: Stamp { seq: 1, time: 2 },
            seq: 3
        }
        .to_bytes()
        .is_err()
    );
    assert!(matches!(
        Child::decode_exact(br#"<Child seq="1"><time>1</time></Child>"#),
        Err(DecodeError::Ambiguous)
    ));
    assert!(matches!(
        Command::decode_exact(b"<Run><mode>2</mode></Run>"),
        Err(DecodeError::Missing)
    ));
    assert!(
        Command::decode_exact(br#"<Run seq="1"><time>5</time><mode>2</mode><time>6</time></Run>"#)
            .is_err()
    );
}

#[test]
fn shared_child_names_are_rejected_on_write() {
    #[xml]
    struct Conflicting {
        #[xml(flatten)]
        stamp: Stamp,
        time: u8,
    }
    assert!(
        Conflicting {
            stamp: Stamp { seq: 1, time: 2 },
            time: 3
        }
        .to_xml()
        .is_err()
    );
}

#[test]
fn skipped_text_and_two_flattened_records() {
    #[xml]
    struct Combined<'a> {
        #[xml(flatten)]
        stamp: Stamp,
        #[xml(text, skip)]
        cache: String,
        #[xml(flatten)]
        identity: Identity<'a>,
    }
    let bytes = br#"<Combined id="x" seq="1"><Tag>2</Tag><time>9</time><Tag>4</Tag></Combined>"#;
    let r = Combined::decode_exact(bytes).unwrap();
    assert_eq!(r.cache, "");
    assert_eq!(r.stamp.time, 9);
    assert_eq!(r.identity.tags, [2, 4]);
    assert_eq!(
        r.to_xml().unwrap(),
        r#"<Combined seq="1" id="x"><time>9</time><Tag>2</Tag><Tag>4</Tag></Combined>"#
    );
}

#[test]
fn expanded_names_and_directional_fields() {
    #[xml(ns = "urn:left", read_only)]
    struct Left {
        key: u8,
    }
    #[xml(ns = "urn:right", write_only)]
    #[derive(Default)]
    struct Right {
        key: u8,
    }
    #[xml(ns = "urn:root")]
    struct Pair {
        #[xml(flatten, read_only)]
        left: Left,
        #[xml(flatten, write_only)]
        right: Right,
        key: u8,
    }
    let p = Pair::decode_exact(
        br#"<Pair xmlns="urn:root"><key>1</key><key xmlns="urn:left">2</key></Pair>"#,
    )
    .unwrap();
    assert_eq!(p.left.key, 2);
    assert_eq!(p.key, 1);
    assert_eq!(
        p.to_xml().unwrap(),
        r#"<n:Pair xmlns:n="urn:root"><n:key xmlns:n="urn:right">0</n:key><n:key xmlns:n="urn:root">1</n:key></n:Pair>"#
    );
}

#[test]
fn exact_parent_beats_nested_fallback_tie() {
    #[derive(Debug)]
    struct Other;
    impl xml::XmlElement for Other {
        fn element_name(&self) -> xml::Name<'_> {
            "Other".into()
        }
        fn match_name(_: xml::Name<'_>) -> xml::Match {
            xml::Match::Fallback
        }
    }
    impl<'de> xml::XmlDecode<'de> for Other {
        fn xml_decode(e: &mut xml::ElementReader<'de, '_>) -> Result<Self, DecodeError> {
            e.skip()?;
            Ok(Self)
        }
    }
    #[xml(read_only)]
    struct Fallbacks {
        #[xml(element)]
        first: Option<Other>,
        #[xml(element)]
        second: Option<Other>,
    }
    #[xml(read_only)]
    struct Parent {
        #[xml(flatten)]
        other: Fallbacks,
        value: u16,
    }
    let p = Parent::decode_exact(b"<Parent><value>2</value></Parent>").unwrap();
    assert_eq!(p.value, 2);
    assert!(p.other.first.is_none() && p.other.second.is_none());
    assert!(matches!(
        Parent::decode_exact(b"<Parent><unknown/></Parent>"),
        Err(DecodeError::Ambiguous)
    ));
    assert!(matches!(
        Parent::decode_exact(b"<Parent><value>bad</value></Parent>"),
        Err(DecodeError::Value(_))
    ));
}
