//! Fault grammar and resource bounds independently of service-specific payloads.
use soap::{Error, Fault, FaultCode, Receiver, Reply, SOAP};
use xml::{DecodeError, Limits, Name, xml};

// Even a model claiming this name cannot turn a SOAP Fault into a success.
#[xml(read_only, ns = SOAP, name = "Fault")]
#[derive(Debug, PartialEq)]
struct Collision;

const CODE: &str = "<e:Code><e:Value>e:Sender</e:Value></e:Code>";
const REASON: &str = "<e:Reason><e:Text xml:lang='en'>  check &amp; retry  </e:Text></e:Reason>";

fn wrap(fields: &str) -> String {
    format!(
        r#"<e:Envelope xmlns:e="{SOAP}" xmlns:d="urn:details">
        <e:Body><e:Fault>{fields}</e:Fault></e:Body></e:Envelope>"#
    )
}

fn read(wire: &str) -> Result<Fault, Error> {
    match soap::decode::<Collision>(wire.as_bytes())? {
        Reply::Fault(fault) => Ok(fault),
        Reply::Success(_) => panic!("reserved Fault reached an application type"),
    }
}

#[test]
fn five_standard_codes_use_the_value_scope_and_keep_reason_whitespace() {
    for (name, code) in [
        ("Sender", FaultCode::Sender),
        ("Receiver", FaultCode::Receiver),
        ("MustUnderstand", FaultCode::MustUnderstand),
        ("VersionMismatch", FaultCode::VersionMismatch),
        ("DataEncodingUnknown", FaultCode::DataEncodingUnknown),
    ] {
        let value = format!("<e:Code><e:Value xmlns='{SOAP}'> {name}\n</e:Value></e:Code>");
        let fault = read(&wrap(&format!("{value}{REASON}"))).unwrap();
        assert_eq!(fault.code, code);
        assert_eq!(fault.reasons[0].text, "  check & retry  ");
        assert_eq!(fault.reasons[0].lang, "en");
        assert!(
            fault.subcodes.is_empty()
                && fault.node.is_none()
                && fault.role.is_none()
                && fault.detail.is_none()
        );
    }
}

#[test]
fn reject_invalid_faults_even_if_the_response_type_would_accept_them() {
    for fields in [
        String::new(),
        CODE.into(),
        REASON.into(),
        format!("{REASON}{CODE}"),
        format!("{CODE}{CODE}{REASON}"),
        format!("{CODE}{REASON}{REASON}"),
        format!("{CODE}<e:Reason/>"),
        format!("{CODE}<e:Reason xml:lang='en'><e:Text>bad</e:Text></e:Reason>"),
        format!("{CODE}<e:Reason><e:Text lang='en'>bad</e:Text></e:Reason>"),
        format!("{CODE}<e:Reason><e:Text xml:lang='en'><inner/></e:Text></e:Reason>"),
        format!("{CODE}<e:Reason><e:Text xml:lang='bad tag'>x</e:Text></e:Reason>"),
        format!("{CODE}{REASON}<e:Role>urn:x</e:Role><e:Node>urn:y</e:Node>"),
        format!("{CODE}{REASON}<e:Node>urn:x</e:Node><e:Node>urn:y</e:Node>"),
        format!("{CODE}{REASON}<e:Role>urn:x</e:Role><e:Role>urn:y</e:Role>"),
        format!("{CODE}{REASON}<e:Node>relative</e:Node>"),
        format!("{CODE}{REASON}<e:Detail/><e:Role>urn:x</e:Role>"),
        format!("{CODE}{REASON}<e:Detail/><e:Detail/>"),
        format!("{CODE}{REASON}<d:Detail/>"),
        format!("{CODE}{REASON}<e:Unexpected/>"),
    ] {
        assert!(
            matches!(read(&wrap(&fields)), Err(Error::InvalidFault(_))),
            "{fields}"
        );
    }
    for value in [
        "Sender",
        "e:Unknown",
        "d:Sender",
        "missing:Sender",
        "e:Sender:x",
        "e:Sender x",
        "",
    ] {
        let code = CODE.replace("e:Sender", value);
        assert!(
            matches!(
                read(&wrap(&format!("{code}{REASON}"))),
                Err(Error::InvalidFault(_))
            ),
            "{value}"
        );
    }
}

#[test]
fn one_value_and_at_most_one_subcode_at_each_level() {
    for fields in [
        "",
        "<e:Subcode><e:Value>d:Missing</e:Value></e:Subcode>",
        "<e:Value>e:Sender</e:Value><e:Value>e:Sender</e:Value>",
        "<e:Value>e:Sender</e:Value><e:Subcode/>",
        "<e:Value>e:Sender</e:Value><e:Subcode><e:Value>missing:Bad</e:Value></e:Subcode>",
        "<e:Value>e:Sender</e:Value><e:Subcode><e:Value>d:X</e:Value></e:Subcode><e:Subcode><e:Value>d:Y</e:Value></e:Subcode>",
    ] {
        assert!(
            matches!(
                read(&wrap(&format!("<e:Code>{fields}</e:Code>{REASON}"))),
                Err(Error::InvalidFault(_))
            ),
            "{fields}"
        );
    }
}

#[test]
fn subcode_depth_is_bounded_even_when_xml_depth_is_raised() {
    let receiver = Receiver::new().limits(Limits {
        depth: 4096,
        ..Limits::default()
    });
    for count in [32, 33, 3000] {
        let open = "<e:Subcode><e:Value>d:Missing</e:Value>".repeat(count);
        let close = "</e:Subcode>".repeat(count);
        let wire = wrap(&format!(
            "<e:Code><e:Value>e:Receiver</e:Value>{open}{close}</e:Code>{REASON}"
        ));
        let result = receiver.decode::<Collision>(wire.as_bytes());
        if count == 32 {
            let Reply::Fault(fault) = result.unwrap() else {
                panic!()
            };
            assert_eq!(fault.subcodes.len(), count);
            assert!(
                fault
                    .subcodes
                    .iter()
                    .all(|q| q.name() == Name::new("urn:details", "Missing"))
            );
        } else {
            assert_eq!(result, Err(Error::InvalidFault(DecodeError::InvalidLimits)));
        }
    }
}

#[test]
fn detail_is_a_self_contained_element_and_only_its_entries_allow_mixed_text() {
    let detail = r#"<e:Detail d:id="A">
        <d:Issue>prefix<x/>suffix</d:Issue><d:Issue xmlns:d="urn:override">2</d:Issue>
    </e:Detail>"#;
    let fault = read(&wrap(&format!("{CODE}{REASON}{detail}"))).unwrap();
    let bytes = fault.detail.unwrap();
    let doc = xml::Document::parse(&bytes).unwrap();
    assert_eq!(doc.root().name(), Name::new(SOAP, "Detail"));
    assert_eq!(doc.root().attribute(("urn:details", "id")).unwrap(), "A");
    assert_eq!(
        doc.root()
            .child(("urn:override", "Issue"))
            .unwrap()
            .text()
            .unwrap(),
        "2"
    );
    assert!(
        String::from_utf8(bytes)
            .unwrap()
            .contains("prefix<x/>suffix")
    );
    let empty = read(&wrap(&format!("{CODE}{REASON}<e:Detail/>"))).unwrap();
    assert!(empty.detail.is_some());
    for invalid in [
        "unwrapped",
        "<![CDATA[text]]>",
        "<d:X/>outside",
        "<d:X/> &#160; <d:Y/>",
    ] {
        let wire = wrap(&format!("{CODE}{REASON}<e:Detail>{invalid}</e:Detail>"));
        assert!(
            matches!(read(&wire), Err(Error::InvalidFault(_))),
            "{invalid}"
        );
    }
}

#[test]
fn encoding_style_cannot_be_smuggled_through_fault_structure_or_detail() {
    let detail = "<e:Detail><d:Issue><inner/></d:Issue></e:Detail>";
    let wire = wrap(&format!("{CODE}{REASON}{detail}"));
    for tag in [
        "e:Fault", "e:Code", "e:Value", "e:Reason", "e:Text", "e:Detail", "d:Issue", "inner",
    ] {
        let add = |value: &str| {
            wire.replace(
                &format!("<{tag}"),
                &format!("<{tag} e:encodingStyle='{value}'"),
            )
        };
        assert_eq!(
            read(&add("urn:unsupported")),
            Err(Error::UnsupportedEncoding),
            "{tag}"
        );
        let result = read(&add(&format!("{SOAP}/encoding/none")));
        if matches!(tag, "inner" | "d:Issue") {
            assert!(result.is_ok(), "{tag}");
        } else {
            assert_eq!(result, Err(Error::UnsupportedEncoding), "{tag}");
        }
    }
}

#[test]
fn reason_language_distinguishes_absence_from_explicit_reset() {
    for language in ["", "EN-GB", "zh-Hant-TW", "zh-A1", "x-demo", " en "] {
        let wire = wrap(&format!(
            "{CODE}{}",
            REASON.replace("'en'", &format!("'{language}'"))
        ));
        let fault = read(&wire).unwrap();
        assert_eq!(fault.reasons[0].lang, language.trim());
    }
    for language in [" ", "123", "e--x", "en-A123456789", "zh_uk", "x-"] {
        let wire = wrap(&format!(
            "{CODE}{}",
            REASON.replace("'en'", &format!("'{language}'"))
        ));
        assert!(
            matches!(read(&wire), Err(Error::InvalidFault(_))),
            "{language}"
        );
    }
}

#[test]
fn fault_requires_a_possible_role_and_well_formed_identifiers() {
    for field in [
        format!("<e:Role>{SOAP}/role/none</e:Role>"),
        "<e:Role>http://sample:abc</e:Role>".into(),
        "<e:Node>urn:node#one#two</e:Node>".into(),
    ] {
        assert!(
            matches!(
                read(&wrap(&format!("{CODE}{REASON}{field}"))),
                Err(Error::InvalidFault(_))
            ),
            "{field}"
        );
    }
}
