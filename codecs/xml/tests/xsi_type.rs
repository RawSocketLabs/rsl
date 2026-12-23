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
