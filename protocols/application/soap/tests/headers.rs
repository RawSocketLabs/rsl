//! Targeting, processing order and separation of SOAP from application attributes.
use soap::{Error, Receiver, Reply, SOAP};
use xml::{ExtensionPolicy, Name, xml};

#[xml(read_only, ns = "urn:service", extensions = ExtensionPolicy::Deny)]
#[derive(Debug, PartialEq)]
struct Ack;

#[xml(read_only, ns = "urn:headers", extensions = ExtensionPolicy::Deny)]
#[derive(Debug, PartialEq)]
struct Trace<'a> {
    #[xml(text)]
    id: &'a str,
}

#[xml(read_only, ns = "urn:headers")]
#[derive(Debug, PartialEq)]
enum Known {
    Trace(String),

    #[xml(ns = "urn:quota")]
    Remaining(u32),

    #[xml(other)]
    Other,
}

fn envelope(blocks: &str) -> String {
    format!(
        r#"<e:Envelope xmlns:e="{SOAP}" xmlns:h="urn:headers" xmlns:q="urn:quota">
    <e:Header>{blocks}</e:Header><e:Body><Ack xmlns="urn:service"/></e:Body></e:Envelope>"#
    )
}

fn no_handlers(blocks: &str) -> Result<Reply<Ack>, Error> {
    soap::decode(envelope(blocks).as_bytes())
}

#[test]
fn mandatory_spellings_targets_and_relay_are_independent() {
    let next = format!("{SOAP}/role/next");
    let ultimate = format!("{SOAP}/role/ultimateReceiver");
    let none = format!("{SOAP}/role/none");
    let receiver = Receiver::new().role(&none).role("urn:custom");
    for (role, targeted) in [
        ("", true),
        (&*next, true),
        (&*ultimate, true),
        (&*none, false),
        ("urn:Custom", false),
        ("urn:custom", true),
        ("urn:relay", false),
    ] {
        let attr = if role.is_empty() {
            String::new()
        } else {
            format!(r#"e:role="{role}""#)
        };
        let block =
            format!(r#"<h:Trace {attr} e:mustUnderstand="&#x20;1 " e:relay="true">ABC</h:Trace>"#);
        let wire = envelope(&block);
        let result = receiver.decode::<Ack>(wire.as_bytes());
        if targeted {
            let Err(Error::MustUnderstand(name)) = result else {
                panic!("{role}")
            };
            assert_eq!(name.name(), Name::new("urn:headers", "Trace"));
        } else {
            assert_eq!(result, Ok(Reply::Success(Ack)));
        }
        let result = receiver.decode_with::<Ack, Trace<'_>>(wire.as_bytes(), |blocks| {
            assert_eq!(blocks.len(), usize::from(targeted));
            if let [block] = blocks {
                assert_eq!(block.value.id, "ABC");
                assert!(
                    wire.as_bytes()
                        .as_ptr_range()
                        .contains(&block.value.id.as_ptr())
                );
                assert_eq!(block.role, if role.is_empty() { &*ultimate } else { role });
                assert!(block.must_understand && block.relay);
            }
            Ok(())
        });
        assert_eq!(result, Ok(Reply::Success(Ack)));
    }
}

#[test]
fn strict_xml_boolean_controls_even_on_skipped_blocks() {
    for value in ["true", "1", " &#x31;", "tr&#117;e"] {
        let block = format!("<h:Trace e:mustUnderstand='{value}'/>");
        assert!(matches!(no_handlers(&block), Err(Error::MustUnderstand(_))));
    }
    for value in ["false", "0", "&#x9;0 ", "fals&#101;"] {
        let block = format!("<h:Trace e:mustUnderstand='{value}' e:relay='1'/>");
        assert_eq!(no_handlers(&block), Ok(Reply::Success(Ack)));
    }
    for attr in ["mustUnderstand", "relay"] {
        for value in ["", "-1", "2", "00", "True", "TRUE", "yes", "１", "&#160;1"] {
            let block = format!("<h:Trace e:role='urn:elsewhere' e:{attr}='{value}'/>");
            assert_eq!(no_handlers(&block), Err(Error::InvalidHeader), "{block}");
        }
    }
}

#[test]
fn qualified_names_and_absolute_roles_are_required_before_skipping() {
    for block in [
        "<Trace/>",
        "<Trace e:role='urn:remote'/>",
        "<h:Trace e:role=''/>",
        "<h:Trace e:role='next' xml:base='http://www.w3.org/2003/05/soap-envelope/role/'/>",
        "<h:Trace e:role='//remote'/>",
        "<h:Trace e:role=':x'/>",
        "<h:Trace e:role='9:role'/>",
        "<h:Trace e:role='urn:not absolute'/>",
        "<h:Trace e:role='urn:role%2'/>",
        "<h:Trace e:role='urn:role%gg'/>",
    ] {
        assert_eq!(no_handlers(block), Err(Error::InvalidHeader), "{block}");
    }
    assert_eq!(
        no_handlers("<h:Trace e:role='  urn:valid.%41  '/>"),
        Ok(Reply::Success(Ack))
    );
}

#[test]
fn only_control_attributes_on_direct_blocks_target_this_receiver() {
    for block in [
        "<h:X mustUnderstand='1'/>",
        "<h:X q:mustUnderstand='1'/>",
        "<h:X xmlns:e='http://schemas.xmlsoap.org/soap/envelope/' e:mustUnderstand='1'/>",
        "<h:X><h:Y e:mustUnderstand='1'/></h:X>",
        "<h:X><h:Y e:mustUnderstand='invalid'/></h:X>",
    ] {
        assert_eq!(no_handlers(block), Ok(Reply::Success(Ack)));
    }
    let block = format!("<h:X xmlns:p='{SOAP}' q:role='urn:remote' p:mustUnderstand='1'/>");
    assert!(matches!(no_handlers(&block), Err(Error::MustUnderstand(_))));
}

#[test]
fn dispatch_uses_wire_order_and_exact_enum_variants() {
    let blocks = r#"<h:Trace>A</h:Trace><q:Unknown/><q:Remaining e:mustUnderstand="true">74</q:Remaining>
        <h:Trace e:role="urn:other"><bad/></h:Trace><h:Trace>B</h:Trace>"#;
    let result = Receiver::new().decode_with::<Ack, Known>(envelope(blocks).as_bytes(), |seen| {
        let [first, second, last] = seen else {
            panic!()
        };
        assert_eq!(first.value, Known::Trace("A".into()));
        assert!(!first.must_understand && !first.relay);
        assert_eq!(second.value, Known::Remaining(74));
        assert!(second.must_understand);
        assert_eq!(last.value, Known::Trace("B".into()));
        Ok(())
    });
    assert_eq!(result, Ok(Reply::Success(Ack)));
    let unknown = envelope("<q:Trace e:mustUnderstand='true'/>");
    let rejected = Receiver::new().decode_with::<Ack, Known>(unknown.as_bytes(), |_| panic!());
    assert!(
        matches!(rejected, Err(Error::MustUnderstand(name)) if name.name() == Name::new("urn:quota", "Trace"))
    );
}

#[test]
fn mandatory_preflight_precedes_typed_header_errors_check_and_body() {
    let blocks = "<q:Remaining>not a number</q:Remaining><h:Missing e:mustUnderstand='1'/>";
    let wire = envelope(blocks).replace("<e:Body>", "<e:Body><truncated");
    let result = Receiver::new().decode_with::<Ack, Known>(wire.as_bytes(), |_| panic!());
    assert!(matches!(result, Err(Error::MustUnderstand(name)) if name.name().local == "Missing"));
    let bad_flag = format!("{blocks}<h:Trace e:mustUnderstand='wrong'/>");
    assert_eq!(no_handlers(&bad_flag), Err(Error::InvalidHeader));
}

#[test]
fn absence_runs_the_check_once_and_a_rejection_preempts_payload_mapping() {
    for wire in [
        envelope(""),
        envelope("<q:Ignored/>"),
        envelope("").replace("<e:Header></e:Header>", ""),
    ] {
        let mut checks = 0;
        let wire = wire.replace("<Ack", "<Wrong");
        let result = Receiver::new().decode_with::<Ack, Known>(wire.as_bytes(), |blocks| {
            checks += 1;
            assert_eq!(blocks, []);
            Err("missing trace")
        });
        assert_eq!(checks, 1);
        assert_eq!(result, Err(Error::Header("missing trace")));
    }
}

#[test]
fn strict_application_attributes_stay_strict_after_control_claims() {
    for block in [
        "<h:Trace e:mustUnderstand='true' q:id='ignored'>ABC</h:Trace>",
        "<h:Trace e:role='urn:other'><unclosed></h:Trace>",
        "<q:Unknown><a>&undefined;</a></q:Unknown>",
        "<h:Trace>ABC</h:Trace>trailing",
        "non-whitespace",
    ] {
        let wire = envelope(block);
        let result = Receiver::new().decode_with::<Ack, Trace<'_>>(wire.as_bytes(), |_| panic!());
        assert!(result.is_err(), "{block}");
    }
}

#[test]
fn malformed_absolute_role_cannot_hide_an_unhandled_mandatory_block() {
    for role in [
        "http://host:bad/path",
        "urn:a#one#two",
        "urn:a[b]",
        "http://x@y@z/",
        "http://[bad]/",
        "http://[127.0.0.1]/",
        "http://[::1]x/",
        "urn:a?q=[]",
    ] {
        let block = format!("<h:X e:role='{role}' e:mustUnderstand='true'/>");
        assert_eq!(no_handlers(&block), Err(Error::InvalidHeader), "{role}");
    }
    for role in [
        "http://host:8080/path?q#f",
        "https://u:p@[2001:db8::1]:443/a",
        "urn:x#a/b?c",
        "http://[v1.foo:3]/",
        "urn:foo%5bbar%5d",
    ] {
        let block = format!("<h:X e:role='{role}' e:mustUnderstand='true'/>");
        let result = Receiver::new()
            .role(role)
            .decode::<Ack>(envelope(&block).as_bytes());
        assert!(matches!(result, Err(Error::MustUnderstand(_))), "{role}");
    }
}

#[test]
fn descendants_of_recognized_blocks_keep_their_own_application_policy() {
    #[xml(read_only, ns = "urn:headers", extensions = ExtensionPolicy::Deny)]
    struct Batch<'a> {
        #[xml(element)]
        item: Trace<'a>,
    }
    let block = r#"<h:Batch e:mustUnderstand="1"><h:Trace e:role="urn:other" e:mustUnderstand="0">ID</h:Trace></h:Batch>"#;
    let input = envelope(block);
    let decode = |bytes: &[u8]| {
        Receiver::new().decode_with::<Ack, Batch<'_>>(bytes, |headers| {
            let [header] = headers else { panic!() };
            assert_eq!(header.value.item.id, "ID");
            Ok(())
        })
    };
    assert_eq!(decode(input.as_bytes()), Ok(Reply::Success(Ack)));
    let unknown = input.replace("e:role", "q:role");
    assert!(matches!(
        decode(unknown.as_bytes()),
        Err(Error::Xml(xml::DecodeError::Unknown {
            attribute: true,
            ..
        }))
    ));
}
