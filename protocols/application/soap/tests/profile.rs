//! Envelope grammar, exact model selection and document-wide limits.
use soap::{Error, Receiver, Reply, SOAP};
use xml::{DecodeError, ErrorKind, ExtensionPolicy, Limits, Name, xml};

#[xml(read_only, ns = "urn:s")]
#[derive(Debug, PartialEq)]
enum ResultType {
    Ack,

    Message(String),

    #[xml(other)]
    Other,
}

#[xml(read_only, ns = "urn:s", extensions = ExtensionPolicy::Deny)]
#[derive(Debug, PartialEq)]
struct Ack;

#[xml(read_only, ns = "urn:s")]
#[derive(Debug, PartialEq)]
struct Label<'a> {
    #[xml(text)]
    value: &'a str,
}

fn envelope(inner: &str) -> String {
    format!(r#"<e:Envelope xmlns:e="{SOAP}" xmlns:s="urn:s">{inner}</e:Envelope>"#)
}

fn message(payload: &str) -> String {
    envelope(&format!("<e:Body>{payload}</e:Body>"))
}

fn parse(wire: &str) -> Result<Reply<ResultType>, Error> {
    soap::decode(wire.as_bytes())
}

#[test]
fn dispatch_uses_expanded_names_and_borrows_from_the_original_buffer() {
    let wire = format!(
        r#"<Envelope xmlns="{SOAP}"><Body xmlns:x="urn:s">
        <x:Label>外気 -2°C</x:Label></Body></Envelope>"#
    );
    let Reply::Success(label) = soap::decode::<Label<'_>>(wire.as_bytes()).unwrap() else {
        panic!()
    };
    assert_eq!(label.value, "外気 -2°C");
    assert!(
        wire.as_bytes()
            .as_ptr_range()
            .contains(&label.value.as_ptr())
    );
    let rebound = message("<s:Ack xmlns:s='urn:other'/>");
    let Err(Error::UnexpectedResponse(name)) = parse(&rebound) else {
        panic!()
    };
    assert_eq!(name.name(), Name::new("urn:other", "Ack"));
    for payload in ["<Ack/>", "<s:Unrecognized/>", "<s:Fault/>", "<e:Header/>"] {
        assert!(
            matches!(parse(&message(payload)), Err(Error::UnexpectedResponse(_))),
            "{payload}"
        );
    }
}

#[test]
fn require_one_envelope_optional_header_and_one_body_in_order() {
    let body = "<e:Body><s:Ack/></e:Body>";
    assert_eq!(parse(&envelope(body)), Ok(Reply::Success(ResultType::Ack)));
    for inner in [
        "",
        "<e:Header/>",
        "<s:Body><s:Ack/></s:Body>",
        "<e:Header/><e:Header/><e:Body><s:Ack/></e:Body>",
        "<e:Body><s:Ack/></e:Body><e:Header/>",
        "<e:Body><s:Ack/></e:Body><e:Body><s:Ack/></e:Body>",
        "<e:Unknown/><e:Body><s:Ack/></e:Body>",
        "<e:Body><s:Ack/></e:Body><extra/>",
    ] {
        assert_eq!(
            parse(&envelope(inner)),
            Err(Error::InvalidEnvelope),
            "{inner}"
        );
    }
    for payload in [
        "",
        "  <!-- empty --> ",
        "<s:Ack/><s:Ack/>",
        "<s:Ack/><e:Fault/>",
    ] {
        assert_eq!(
            parse(&message(payload)),
            Err(Error::InvalidBody),
            "{payload}"
        );
    }
    for inner in [
        "x<e:Body><s:Ack/></e:Body>",
        "<e:Body><![CDATA[x]]><s:Ack/></e:Body>",
        "<e:Body><s:Ack/>&#xa0;</e:Body>",
        "<e:Header plain='x'/><e:Body><s:Ack/></e:Body>",
        "<e:Body plain='x'><s:Ack/></e:Body>",
    ] {
        assert!(parse(&envelope(inner)).is_err(), "{inner}");
    }
    assert_eq!(
        parse(&envelope(body).replace(SOAP, "http://schemas.xmlsoap.org/soap/envelope/")),
        Err(Error::VersionMismatch)
    );
    assert_eq!(
        parse("<s:Event xmlns:s='urn:s'/>"),
        Err(Error::InvalidEnvelope)
    );
    let qualified = envelope("<e:Header xml:lang='es'/><e:Body s:name='x'><s:Ack/></e:Body>");
    assert_eq!(parse(&qualified), Ok(Reply::Success(ResultType::Ack)));
    assert_eq!(
        parse(&qualified.replace("xmlns:e=", "id='x' xmlns:e=")),
        Err(Error::InvalidEnvelope)
    );
}

#[test]
fn declaration_inner_comments_and_literal_pi_markers_are_data() {
    let message =
        message("<s:Message><!-- <?pi?> --><![CDATA[<?xml x?> :encodingStyle]]></s:Message>");
    for prefix in [
        "",
        "<?xml version='1.0'?>\n",
        "\u{feff}<?xml\nversion=\"1.0\"?>",
    ] {
        assert_eq!(
            parse(&format!("{prefix}{message}")),
            Ok(Reply::Success(ResultType::Message(
                "<?xml x?> :encodingStyle".into()
            )))
        );
    }
}

#[test]
fn reject_extra_infoset_children_processing_instructions_and_dtds() {
    let good = message("<s:Ack/>");
    for wire in [
        format!("<!--before-->{good}"),
        format!("<?xml version='1.0'?> \n<!--before-->{good}"),
        format!("{good}<!--after--> \t"),
        format!("{good}<?after test?>"),
        format!("<?xml-stylesheet href='style'?>{good}"),
        format!("<!DOCTYPE e:Envelope>{good}"),
        format!("{good}{good}"),
        format!("{good}junk"),
        format!("{good}<!--"),
        message("<s:Ack/><?target data?>"),
        envelope("<e:Header><s:X><?inside?></s:X></e:Header><e:Body><s:Ack/></e:Body>"),
    ] {
        assert!(parse(&wire).is_err(), "{wire}");
    }
}

#[test]
fn literal_encoding_is_legal_only_on_application_content() {
    let literal = format!("e:encodingStyle='{SOAP}/encoding/none'");
    let good = envelope(&format!(
        "<e:Header><s:X {literal}/></e:Header><e:Body><s:Ack {literal}/></e:Body>"
    ));
    assert_eq!(
        soap::decode::<Ack>(good.as_bytes()),
        Ok(Reply::Success(Ack))
    );
    for tag in ["e:Envelope", "e:Header", "e:Body"] {
        let bad = good.replace(&format!("<{tag}"), &format!("<{tag} {literal}"));
        assert_eq!(parse(&bad), Err(Error::UnsupportedEncoding), "{tag}");
    }
    for header in ["NotUnderstood", "Upgrade"] {
        let bad = good.replace("<s:X ", &format!("<e:{header} "));
        assert_eq!(parse(&bad), Err(Error::UnsupportedEncoding));
    }
    for bad in [
        good.replace("/encoding/none", "/encoding/soap"),
        message("<s:Ack e:encodingStyle=''/>"),
        message("<s:Ack><unknown><nested e:encodingStyle='urn:other'/></unknown></s:Ack>"),
        envelope(
            "<e:Header><s:X e:role='urn:other'><a e:encodingStyle='urn:else'/></s:X></e:Header><e:Body><s:Ack/></e:Body>",
        ),
    ] {
        assert_eq!(parse(&bad), Err(Error::UnsupportedEncoding), "{bad}");
    }
    assert_eq!(
        parse(&message("<s:Ack s:encodingStyle='urn:other'/>")),
        Ok(Reply::Success(ResultType::Ack))
    );
}

#[test]
fn soap_header_controls_on_body_entries_do_not_target_a_receiver() {
    let good = message("<s:Ack e:role='next' e:mustUnderstand='2' e:relay='x'/>");
    assert_eq!(
        soap::decode::<Ack>(good.as_bytes()),
        Ok(Reply::Success(Ack))
    );
    let bad = good.replace("e:role", "s:role");
    assert!(matches!(
        soap::decode::<Ack>(bad.as_bytes()),
        Err(Error::Xml(DecodeError::Unknown {
            attribute: true,
            ..
        }))
    ));
}

#[test]
fn limits_apply_to_skipped_content_and_byte_budget_precedes_utf8() {
    let wire = envelope(
        "<e:Header><s:Skipped><deep a='1' b='2' c='3'>12345</deep></s:Skipped></e:Header><e:Body><s:Ack/></e:Body>",
    );
    let exact = Limits {
        bytes: wire.len(),
        depth: 4,
        elements: 6,
        attributes: 3,
        text: 5,
    };
    assert_eq!(
        Receiver::new().limits(exact).decode::<Ack>(wire.as_bytes()),
        Ok(Reply::Success(Ack))
    );
    for limits in [
        Limits {
            bytes: wire.len() - 1,
            ..exact
        },
        Limits { depth: 3, ..exact },
        Limits {
            elements: 5,
            ..exact
        },
        Limits {
            attributes: 2,
            ..exact
        },
        Limits { text: 4, ..exact },
    ] {
        let result = Receiver::new()
            .limits(limits)
            .decode::<Ack>(wire.as_bytes());
        assert!(
            matches!(
                result,
                Err(Error::Xml(DecodeError::Xml(xml::Error {
                    kind: ErrorKind::Limit,
                    ..
                })))
            ),
            "{limits:?} {result:?}"
        );
    }
    let mut input = wire.into_bytes();
    input.push(0xff);
    for (limit, kind) in [
        (exact.bytes, ErrorKind::Limit),
        (input.len(), ErrorKind::Character),
    ] {
        let result = Receiver::new()
            .limits(Limits {
                bytes: limit,
                ..exact
            })
            .decode::<Ack>(&input);
        let Err(Error::Xml(DecodeError::Xml(error))) = result else {
            panic!()
        };
        assert_eq!(error.kind, kind);
        assert_eq!(
            error.offset,
            if kind == ErrorKind::Limit {
                0
            } else {
                input.len() - 1
            }
        );
    }
}

#[test]
fn early_literal_marker_cannot_hide_later_encoding_or_instructions() {
    let marker = format!("e:encodingStyle='{SOAP}/encoding/none'");
    let payload = format!("<s:Ack {marker}><a><b/></a></s:Ack>");
    let wire = message(&payload);
    for replacement in [
        "<b xmlns:t='http://www.w3.org/2003/05/soap-envelope' t:encodingStyle='urn:unknown'/>",
        "<!-- :encodingStyle --><b e:encodingStyle='urn:unknown'/>",
        "<b s:encodingStyle='business data'/><b e:encodingStyle='urn:unknown'/>",
        "<b/><?pi?>",
    ] {
        assert!(
            parse(&wire.replace("<b/>", replacement)).is_err(),
            "{replacement}"
        );
    }
    assert_eq!(parse(&wire), Ok(Reply::Success(ResultType::Ack)));
}
