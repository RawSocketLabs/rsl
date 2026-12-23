//! Schema instance selectors are expanded names, including on nested fields.
#![cfg(feature = "derive")]
use xml::{DecodeError, Encoder, ExtensionPolicy, Name, QName, ValueError, XSI, xml};

#[xml(xsi_type, ns = "urn:a")]
#[derive(Debug, PartialEq)]
enum Item {
    Camera {
        #[xml(attribute)]
        id: u8,
    },
    #[xml(ns = "urn:b", name = "Camera")]
    Remote(u16),
    #[xml(ns = "")]
    Local,
    #[xml(other)]
    Other(QName),
}

fn item(attrs: &str) -> Result<Item, DecodeError> {
    let xml = format!("<a:Item xmlns:a='urn:a' xmlns:i='{XSI}' {attrs}/>");
    Item::decoder()
        .extensions(ExtensionPolicy::Deny)
        .decode_exact(xml.as_bytes())
}

#[test]
fn aliases_defaults_and_late_bindings() {
    for attrs in [
        "i:type='a:Camera' id='4'",
        "i:type=' Camera ' xmlns='urn:a' id='4'",
        "i:type='&#x9;v:Cam&#101;ra ' id='4' xmlns:v='urn:a'",
    ] {
        assert_eq!(item(attrs), Ok(Item::Camera { id: 4 }));
    }
    assert_eq!(item("i:type='Local'"), Ok(Item::Local));
    let wire =
        format!("<Item xmlns='urn:a' xmlns:x='{XSI}' x:type='t:Camera' xmlns:t='urn:b'>17</Item>");
    assert_eq!(Item::decode_exact(wire.as_bytes()), Ok(Item::Remote(17)));
}

#[test]
fn known_and_open_values_round_trip_with_new_prefixes() {
    let unknown = item("i:type='v:Camera' xmlns:v='urn:vendor'").unwrap();
    assert_eq!(
        unknown,
        Item::Other(QName::new("urn:vendor", "Camera").unwrap())
    );
    for value in [
        unknown,
        Item::Local,
        Item::Camera { id: 1 },
        Item::Remote(99),
    ] {
        let auto = value.to_bytes().unwrap();
        assert_eq!(Item::decode_exact(&auto).unwrap(), value);
        let wire = Encoder::new()
            .root_prefix(XSI, "schema")
            .unwrap()
            .root_prefix("urn:vendor", "ext")
            .unwrap()
            .to_vec(&value)
            .unwrap();
        assert!(std::str::from_utf8(&wire).unwrap().contains("schema:type="));
        assert_eq!(Item::decode_exact(&wire).unwrap(), value);
    }
    assert!(
        Item::Other(QName::new("urn:a", "Camera").unwrap())
            .to_bytes()
            .is_err()
    );
}

#[test]
fn malformed_or_missing_selectors_and_known_payload_errors_never_fall_back() {
    for attrs in ["", "type='Local'", "xmlns:xsi='urn:wrong' xsi:type='Local'"] {
        assert_eq!(item(attrs), Err(DecodeError::Missing));
    }
    assert_eq!(
        item("i:type='x:Camera'"),
        Err(DecodeError::Value(ValueError::UnboundPrefix))
    );
    for token in ["", "a:", "a:b:c", "two tokens", "xmlns:X"] {
        assert_eq!(
            item(&format!("i:type='{token}'")),
            Err(DecodeError::Value(ValueError::Invalid))
        );
    }
    assert_eq!(item("i:type='a:Camera'"), Err(DecodeError::Missing));
    assert!(item("i:type='a:Camera' id='256'").is_err());
    assert!(item("i:type='Local' extra='1'").is_err());
    assert!(item(&format!("i:type='Local' xmlns:j='{XSI}' j:type='Local'")).is_err());
}

#[test]
fn sibling_scopes_and_unknown_extensions() {
    #[xml]
    struct Batch {
        item: Vec<Item>,
    }
    let wire = format!(
        "<Batch xmlns:i='{XSI}' xmlns:t='urn:a'><item xmlns:t='urn:b' i:type='t:Camera'>7</item><item i:type='t:Camera' id='8'/><item i:type='t:Future'><data/></item></Batch>"
    );
    let batch = Batch::decoder()
        .extensions(ExtensionPolicy::Preserve)
        .capture_exact(wire.as_bytes())
        .unwrap();
    assert_eq!(batch.item[0], Item::Remote(7));
    assert_eq!(batch.item[1], Item::Camera { id: 8 });
    let Item::Other(q) = &batch.item[2] else {
        panic!()
    };
    assert_eq!(q.name(), Name::new("urn:a", "Future"));
    assert_eq!(batch.extensions().len(), 1);
    let encoded = batch.to_bytes().unwrap();
    assert_eq!(Batch::decode_exact(&encoded).unwrap().item, batch.item);
    assert!(std::str::from_utf8(&encoded).unwrap().contains("data"));
}

#[test]
fn duplicate_expanded_variants_and_reserved_attribute() {
    #[xml(xsi_type)]
    #[derive(Debug)]
    enum E {
        A,
        #[xml(name = "A")]
        B,
        C {
            #[xml(attribute,ns=XSI,name="type")]
            selector: QName,
        },
    }
    assert!(E::B.to_bytes().is_err());
    for name in ["A", "C", "D"] {
        let wire = format!("<E xmlns:i='{XSI}' i:type='{name}'/>");
        assert_eq!(
            E::decode_exact(wire.as_bytes()).unwrap_err(),
            if name == "D" {
                DecodeError::Unexpected
            } else {
                DecodeError::Ambiguous
            }
        );
    }
}

#[test]
fn fallback_respects_directional_names() {
    #[xml(xsi_type)]
    enum E {
        #[xw(name = "Wire")]
        Known,
        #[xml(other)]
        Unknown(QName),
    }
    for name in ["Known", "Wire"] {
        assert!(
            E::Unknown(QName::new("", name).unwrap())
                .to_bytes()
                .is_err()
        );
    }
    assert!(E::Known.to_xml().unwrap().contains("Wire"));
}

#[test]
fn escaped_fallbacks_own_local_names_and_share_the_inherited_uri() {
    #[xml]
    struct Batch {
        item: Vec<Item>,
    }
    let batch = {
        let input = format!(
            "<Batch xmlns:i='{XSI}' xmlns:v='urn:vendor'><item i:type='v:Cam&#101;ra'/><item i:type='v:L&#101;ns'/></Batch>"
        );
        Batch::decode_exact(input.as_bytes()).unwrap()
    };
    let [Item::Other(first), Item::Other(second)] = batch.item.as_slice() else {
        panic!()
    };
    assert_eq!(first.name(), Name::new("urn:vendor", "Camera"));
    assert_eq!(second.name(), Name::new("urn:vendor", "Lens"));
    assert!(core::ptr::eq(
        first.name().namespace,
        second.name().namespace
    ));
}

#[test]
fn borrowed_selectors_still_validate_output_names() {
    #[xml(xsi_type)]
    enum Invalid {
        #[xml(name = "bad:local")]
        Local,
        #[xml(ns = "http://www.w3.org/2000/xmlns/")]
        Namespace,
    }
    for value in [Invalid::Local, Invalid::Namespace] {
        assert_eq!(value.to_bytes(), Err(xml::EncodeError::InvalidValue));
    }
}

#[test]
fn inherited_root_preferences_match_scalar_output() {
    #[xml]
    struct Batch {
        item: Vec<Item>,
    }
    let batch = Batch {
        item: vec![
            Item::Remote(7),
            Item::Other(QName::new("urn:b", "Lens").unwrap()),
        ],
    };
    let wire = Encoder::new()
        .root_prefix(XSI, "i")
        .unwrap()
        .root_prefix("urn:b", "b")
        .unwrap()
        .to_vec(&batch)
        .unwrap();
    assert_eq!(
        std::str::from_utf8(&wire).unwrap(),
        format!(
            r#"<Batch xmlns:i="{XSI}" xmlns:b="urn:b"><item i:type="b:Camera">7</item><item i:type="b:Lens"/></Batch>"#
        )
    );
    assert_eq!(Batch::decode_exact(&wire).unwrap().item, batch.item);
}

#[test]
fn reused_encoder_keeps_order_across_lookup_threshold_and_failed_document() {
    for count in [0, 6, 7, 62] {
        let mut encoder = Encoder::new()
            .root_prefix(XSI, "型")
            .unwrap()
            .root_prefix("urn:b", "機")
            .unwrap();
        for i in (0..count).rev() {
            encoder = encoder
                .root_prefix(&format!("urn:{i}"), &format!("p{i}"))
                .unwrap();
        }
        let mut out = b"previous".to_vec();
        let invalid = Item::Other(QName::new("urn:a", "Camera").unwrap());
        assert!(encoder.encode_into(&invalid, &mut out).is_err());
        assert_eq!(out, b"previous");
        let value = Item::Remote(81);
        encoder.encode_into(&value, &mut out).unwrap();
        let wire = &out[8..];
        assert_eq!(encoder.to_vec(&value).unwrap(), wire);
        let text = std::str::from_utf8(wire).unwrap();
        assert!(text.contains("型:type=\"機:Camera\""));
        assert!(text.contains(&format!("xmlns:型=\"{XSI}\" xmlns:機=\"urn:b\"")));
        assert_eq!(Item::decode_exact(wire).unwrap(), value);
    }
}

#[test]
fn preserved_selector_uses_the_output_mapping_when_its_namespace_changes() {
    #[xml(xsi_type)]
    enum Message {
        #[xml(ns = "urn:in")]
        #[xw(ns = "urn:out")]
        Data,
    }
    #[xml(xsi_type, name = "Message")]
    #[derive(Debug, PartialEq)]
    enum Destination {
        #[xml(ns = "urn:out")]
        Data,
    }
    let source = format!("<Message xmlns:i='{XSI}' xmlns:d='urn:in' i:type='d:Data'/>");
    let captured = Message::decoder()
        .fidelity(xml::Fidelity::Preserved)
        .capture_exact(source.as_bytes())
        .unwrap();
    let wire = captured.to_bytes().unwrap();
    assert_eq!(Destination::decode_exact(&wire), Ok(Destination::Data));
}

#[test]
fn preserved_selector_keeps_bare_spelling_without_extra_bindings() {
    let source = format!("<Item xmlns=\"urn:a\" xmlns:i=\"{XSI}\" i:type=' Cam&#101;ra ' id='8'/>");
    let saved = Item::decoder()
        .fidelity(xml::Fidelity::Preserved)
        .capture_exact(source.as_bytes())
        .unwrap();
    assert_eq!(saved.to_xml().unwrap(), source);
}
