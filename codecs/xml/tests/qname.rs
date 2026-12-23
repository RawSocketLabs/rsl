//! `QName` values use the namespace context of the element carrying the value.
use std::borrow::Cow;
use xml::{EncodeError, Name, QName, ValueError, ValueWriter, XmlDecodeValue, XmlEncodeValue};

const SOAP: &str = "http://www.w3.org/2003/05/soap-envelope";
#[cfg(feature = "derive")]
const XML: &str = "http://www.w3.org/XML/1998/namespace";

#[test]
fn expanded_identity_and_context_free_errors() {
    #[cfg(target_has_atomic = "ptr")]
    fn assert_send_sync<T: Send + Sync>() {}
    let q = QName::try_from(Name::new(SOAP, "Receiver")).unwrap();
    assert_eq!(q, QName::new(SOAP, "Receiver").unwrap());
    assert_eq!(
        QName::decode_value(Cow::Borrowed("Receiver")),
        Err(ValueError::MissingNamespaceContext)
    );
    let mut text = String::new();
    assert_eq!(
        q.encode_value(&mut ValueWriter::new(&mut text)),
        Err(EncodeError::MissingNamespaceContext)
    );
    assert_eq!(text, "");
    for (uri, local) in [
        ("", ""),
        ("", "0x"),
        ("", "a:b"),
        ("a\0", "T"),
        ("http://www.w3.org/2000/xmlns/", "T"),
    ] {
        assert_eq!(QName::new(uri, local), Err(ValueError::Invalid));
    }
    #[cfg(target_has_atomic = "ptr")]
    assert_send_sync::<QName>();
    #[cfg(target_has_atomic = "ptr")]
    assert_send_sync::<ValueWriter<'static>>();
}

#[cfg(feature = "derive")]
mod typed {
    use super::*;
    use xml::{
        Case, DecodeError, Decoder, ElementReader, ElementWriter, Encoder, Fidelity, Nullable,
        Preserved, XSI, XmlDecode, XmlEncode, xml,
    };

    #[xml(ns=SOAP,rename_all=Case::Pascal)]
    #[derive(Debug, PartialEq)]
    struct Code {
        value: QName,
    }

    #[test]
    fn fault_codes_survive_every_split_and_buffer_reuse() {
        let input = format!(
            "<env:Code xmlns:env='{SOAP}'><env:Value> env:Receiv&#101;r </env:Value></env:Code>"
        );
        let bytes = input.as_bytes();
        for split in 0..bytes.len() {
            let code = {
                let mut stream = Decoder::default().stream();
                stream.receive(&bytes[..split]).unwrap();
                assert!(stream.next_owned::<Code>().unwrap().is_none());
                stream.receive(&bytes[split..]).unwrap();
                let first = stream.next_owned::<Code>().unwrap().unwrap();
                stream.receive(bytes).unwrap();
                assert_eq!(stream.next_owned::<Code>().unwrap().unwrap(), first);
                first
            };
            assert_eq!(code.value.name(), Name::new(SOAP, "Receiver"));
        }
        let code = Code::decode_exact(bytes).unwrap();
        let wire = Encoder::new()
            .root_prefix(SOAP, "s")
            .unwrap()
            .to_xml(&code)
            .unwrap();
        assert_eq!(
            wire,
            format!(r#"<s:Code xmlns:s="{SOAP}"><s:Value>s:Receiver</s:Value></s:Code>"#)
        );
        assert_eq!(Code::decode_exact(wire.as_bytes()).unwrap(), code);
    }

    #[xml(name = "v")]
    #[derive(Debug, PartialEq)]
    struct Scalar {
        #[xml(attribute,ns=XSI,name="type")]
        kind: Option<QName>,

        #[xml(text)]
        value: QName,
    }

    #[test]
    fn late_declarations_references_and_default_namespaces() {
        #[xml(name = "r", ns = "U")]
        struct Root {
            v: Scalar,
            #[xml(name = "v", ns = "")]
            reset: Scalar,
        }
        let input =
            format!("<v i:type='p&#58;Camera' xmlns:i='{XSI}' xmlns:p='urn:d'>xml:lang</v>");
        let v = Scalar::decode_exact(input.as_bytes()).unwrap();
        assert_eq!(v.kind.unwrap().name(), Name::new("urn:d", "Camera"));
        assert_eq!(v.value.name(), Name::new(XML, "lang"));
        let input = format!(
            "<r xmlns='U' xmlns:i='{XSI}'><v i:type='T'> T </v><v xmlns='' i:type='T'>T</v></r>"
        );
        let root = Root::decode_exact(input.as_bytes()).unwrap();
        for (v, uri) in [(root.v, "U"), (root.reset, "")] {
            assert_eq!(v.kind.as_ref(), Some(&v.value));
            assert_eq!(v.value.name(), Name::new(uri, "T"));
        }
    }

    #[test]
    fn scope_survives_end_and_unwinds_before_the_next_sibling() {
        struct Pair(QName, QName);
        impl<'de> XmlDecode<'de> for Pair {
            fn xml_decode(e: &mut ElementReader<'de, '_>) -> Result<Self, DecodeError> {
                let value = e.text()?;
                Ok(Self(value, e.attribute("a")?))
            }
        }
        #[xml(read_only)]
        struct Batch {
            v: Vec<Pair>,
        }
        let wire=br#"<Batch xmlns:p="outer"><v a="p:X" xmlns:p="inner">p:X</v><v a="p:X">p:<![CDATA[X]]></v><v xmlns:p="third" a="p:X">p:<!--split-->X</v></Batch>"#;
        let batch = Batch::decode_exact(wire).unwrap();
        assert_eq!(batch.v.len(), 3);
        for (pair, uri) in batch.v.iter().zip(["inner", "outer", "third"]) {
            assert_eq!(pair.0, pair.1);
            assert_eq!(pair.0.name(), Name::new(uri, "X"));
        }
    }

    #[test]
    fn invalid_and_unbound_values_are_model_errors() {
        #[xml(name = "v")]
        struct Plain(String);
        for raw in [
            "", ":T", "p:", "p:T:x", "xmlns:T", "p: T", "x y", "1bad", "\u{a0}X",
        ] {
            let input = format!("<v>{raw}</v>");
            assert_eq!(
                Scalar::decode_exact(input.as_bytes()),
                Err(DecodeError::Value(ValueError::Invalid)),
                "{raw}"
            );
        }
        let mut stream = Decoder::default().stream();
        stream.receive(b"<v>p:T</v>").unwrap();
        assert_eq!(
            stream.peek::<Scalar>(),
            Err(DecodeError::Value(ValueError::UnboundPrefix))
        );
        assert_eq!(stream.next_owned::<Plain>().unwrap().unwrap().0, "p:T");
    }

    #[xml]
    #[derive(Debug, PartialEq)]
    struct Fields {
        #[xml(attribute)]
        a: QName,

        #[xml(attribute)]
        b: QName,

        #[xml(text, list)]
        names: Vec<QName>,
    }
    #[test]
    fn reserve_and_reuse_bindings_across_attributes_and_lists() {
        let q = QName::new("urn:a&b", "測").unwrap();
        let fields = Fields {
            a: q.clone(),
            b: q.clone(),
            names: vec![q.clone(), QName::new("other", "Two").unwrap(), q],
        };
        let wire = Encoder::new()
            .root_prefix("reserved", "q")
            .unwrap()
            .to_xml(&fields)
            .unwrap();
        assert_eq!(wire.matches("xmlns:q1=").count(), 1, "{wire}");
        assert!(wire.contains(">q1:測 q2:Two q1:測<"), "{wire}");
        assert_eq!(Fields::decode_exact(wire.as_bytes()).unwrap(), fields);
    }

    #[test]
    fn attribute_and_value_share_a_preferred_prefix_without_duplicates() {
        let q = QName::new(XSI, "T").unwrap();
        let value = Scalar {
            kind: Some(q.clone()),
            value: q,
        };
        let wire = Encoder::new()
            .prefix(XSI, "i")
            .unwrap()
            .to_xml(&value)
            .unwrap();
        assert_eq!(wire.matches("xmlns:i=").count(), 1);
        assert_eq!(Scalar::decode_exact(wire.as_bytes()).unwrap(), value);
    }

    #[test]
    fn grouped_children_and_attribute_lists_resolve_at_their_owners() {
        #[xml]
        #[derive(Debug, PartialEq)]
        struct Groups {
            #[xml(attribute, list(separator = ","))]
            attr: Vec<QName>,

            #[xml(list, chunk_size = 2)]
            item: Vec<QName>,

            tail: Nullable<QName>,
        }
        let input=br#"<Groups attr="p:A,p:B" xmlns:p="U"><item xmlns:p="V">p:X p:Y</item><item>p:Z</item><tail>p:T</tail></Groups>"#;
        let value = Groups::decode_exact(input).unwrap();
        assert_eq!(value.attr[0].name(), Name::new("U", "A"));
        assert_eq!(value.item[1].name(), Name::new("V", "Y"));
        assert_eq!(value.item[2].name(), Name::new("U", "Z"));
        assert_eq!(
            Groups::decode_exact(&value.to_bytes().unwrap()).unwrap(),
            value
        );
    }

    #[test]
    fn preservation_retains_scope_and_detached_names_rebind() {
        #[xml]
        struct Reply<'a> {
            v: Vec<Preserved<'a, QName>>,
        }
        let input = br#"<Reply xmlns:p="outer"><v xmlns:p="inner">p:&#88;</v><v>p:X</v></Reply>"#;
        for mode in [Fidelity::Exact, Fidelity::Preserved, Fidelity::Semantic] {
            let captured = Reply::decoder()
                .fidelity(mode)
                .capture_exact(input)
                .unwrap();
            let wire = captured.to_bytes().unwrap();
            if mode != Fidelity::Semantic {
                assert_eq!(wire, input);
            }
            let again = Reply::decode_exact(&wire).unwrap();
            assert_eq!(again.v[0].name(), Name::new("inner", "X"));
            assert_eq!(again.v[1].name(), Name::new("outer", "X"));
            let detached = captured.into_inner();
            let renamed = Encoder::new()
                .root_prefix("outer", "p")
                .unwrap()
                .to_vec(&detached)
                .unwrap();
            let moved = Reply::decode_exact(&renamed).unwrap();
            assert_eq!(moved.v[0].name(), Name::new("inner", "X"));
        }
    }

    #[test]
    fn sealed_owner_only_allows_existing_bindings_and_rolls_back() {
        #[xml(write_only)]
        struct Root {
            item: Late,
        }
        struct Late;
        impl XmlEncode for Late {
            fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
                e.text(" ")?;
                e.text(&QName::new(SOAP, "Sender").unwrap())
            }
        }
        let root = Root { item: Late };
        let mut bytes = b"prefix".to_vec();
        assert_eq!(
            root.encode_into(&mut bytes),
            Err(EncodeError::NamespaceConflict)
        );
        assert_eq!(bytes, b"prefix");
        let wire = Encoder::new()
            .root_prefix(SOAP, "s")
            .unwrap()
            .to_xml(&root)
            .unwrap();
        assert!(wire.contains(" s:Sender"));
    }

    #[test]
    fn automatic_attribute_prefixes_cannot_change_qname_values() {
        #[xml]
        #[derive(Debug, PartialEq)]
        struct Parent {
            #[xml(attribute, ns = "B")]
            id: u8,
            #[xml(attribute, ns = "C")]
            slot: u8,
            child: Child,
        }
        #[xml]
        #[derive(Debug, PartialEq)]
        struct Child {
            #[xml(attribute, ns = "A")]
            kind: QName,
            #[xml(attribute, ns = "D")]
            other: QName,
        }
        let parent = Parent {
            id: 1,
            slot: 2,
            child: Child {
                kind: QName::new("B", "Kind").unwrap(),
                other: QName::new("C", "Other").unwrap(),
            },
        };
        let wire = parent.to_bytes().unwrap();
        assert_eq!(Parent::decode_exact(&wire).unwrap(), parent);
    }

    #[test]
    fn restored_default_rejects_bare_qname_that_would_change_meaning() {
        #[xml]
        enum Payload {
            Known,
            #[xml(other)]
            Foreign(xml::RawElement),
        }
        struct Append(Payload);
        impl XmlEncode for Append {
            fn xml_encode(&self, out: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
                self.0.xml_encode(out)?;
                out.text(&QName::new("", "T").unwrap())
            }
        }
        #[xml(write_only)]
        struct Parent {
            #[xml(name = "v", ns = "U")]
            child: Append,
        }
        let payload = Payload::decode_exact(b"<v xmlns = 'U'/>").unwrap();
        let parent = Parent {
            child: Append(payload),
        };
        assert_eq!(parent.to_bytes(), Err(EncodeError::NamespaceConflict));
    }

    #[test]
    fn failed_scalar_does_not_commit_namespaces() {
        struct Invalid;
        impl XmlEncodeValue for Invalid {
            fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), EncodeError> {
                out.qname(Name::new("bad", "T"))?;
                out.push_str("\0");
                Ok(())
            }
        }
        struct Recover;
        impl XmlEncode for Recover {
            fn xml_encode(&self, out: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
                assert_eq!(out.text(&Invalid), Err(EncodeError::InvalidValue));
                out.text(&QName::new("good", "U").unwrap())
            }
        }
        let mut bytes = Vec::new();
        let mut w = xml::Writer::new(&mut bytes);
        w.element("v", &Recover).unwrap();
        w.finish().unwrap();
        assert_eq!(bytes, br#"<v xmlns:q="good">q:U</v>"#);
    }

    #[test]
    fn long_uri_is_shared_across_many_tokens() {
        #[xml]
        struct Types {
            #[xml(text, list)]
            values: Vec<QName>,
        }
        let uri = "u".repeat(65536);
        let wire = format!("<Types xmlns:p='{uri}'>{}</Types>", "p:T ".repeat(4096));
        let types = Types::decode_exact(wire.as_bytes()).unwrap();
        drop(wire);
        let first = types.values[0].name().namespace;
        assert_eq!(first, uri);
        assert_eq!(types.values.len(), 4096);
        assert!(
            types
                .values
                .iter()
                .all(|q| core::ptr::eq(first, q.name().namespace))
        );
    }

    #[test]
    fn custom_scalar_and_flattened_attributes_use_the_same_scope() {
        #[derive(Debug, PartialEq)]
        struct Kind(QName);
        impl XmlDecodeValue<'_> for Kind {
            fn decode_value(_: Cow<'_, str>) -> Result<Self, ValueError> {
                Err(ValueError::MissingNamespaceContext)
            }
            fn decode_value_in(
                text: Cow<'_, str>,
                scope: xml::ValueScope<'_>,
            ) -> Result<Self, ValueError> {
                scope.resolve_qname(&text).map(Self)
            }
        }
        impl XmlEncodeValue for Kind {
            fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), EncodeError> {
                out.qname(self.0.name())
            }
        }
        #[xml]
        #[derive(Debug, PartialEq)]
        struct Meta {
            #[xml(attribute)]
            kind: Kind,
        }
        #[xml]
        #[derive(Debug, PartialEq)]
        struct Report {
            #[xml(flatten)]
            meta: Meta,
            #[xml(cdata)]
            detail: QName,
        }
        let report=Report::decode_exact(b"<Report kind='d:Camera' xmlns:d='urn:d'><detail><![CDATA[d:Camera]]></detail></Report>").unwrap();
        assert_eq!(report.meta.kind.0, report.detail);
        assert_eq!(
            Report::decode_exact(&report.to_bytes().unwrap()).unwrap(),
            report
        );
    }

    #[test]
    fn repeated_scalar_calls_share_bindings_and_preserve_inline_offsets() {
        struct Pair;
        impl XmlEncodeValue for Pair {
            fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), EncodeError> {
                out.push_str("測 ");
                out.qname(Name::new("urn:first", "One"))?;
                out.push_str(" + a long literal that spills beyond the inline buffer + ");
                out.qname(Name::new("urn:second", "Two"))
            }
        }
        struct Message;
        impl XmlEncode for Message {
            fn xml_encode(&self, out: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
                out.text(&Pair)
            }
        }
        let mut bytes = Vec::new();
        let mut w = xml::Writer::new(&mut bytes);
        w.element("v", &Message).unwrap();
        w.finish().unwrap();
        assert_eq!(
            xml::Document::parse(&bytes).unwrap().root().text().unwrap(),
            "測 q:One + a long literal that spills beyond the inline buffer + q1:Two"
        );
    }

    #[test]
    fn restored_preference_cannot_be_reused_for_a_different_attribute_value() {
        #[xml]
        enum Payload {
            Known,
            #[xml(other)]
            Foreign(xml::RawElement),
        }
        #[xml]
        struct Extra {
            #[xml(attribute, ns = "urn:new")]
            id: QName,
        }
        struct Append(Payload);
        impl XmlEncode for Append {
            fn xml_encode(&self, out: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
                self.0.xml_encode(out)?;
                out.element(
                    "extra",
                    &Extra {
                        id: QName::new("urn:old", "T").unwrap(),
                    },
                )
            }
        }
        #[xml(write_only)]
        struct Parent {
            child: Append,
        }
        #[xml(read_only, name = "Parent")]
        struct Read {
            child: Child,
        }
        #[xml(read_only)]
        struct Child {
            extra: Extra,
        }
        let payload = Payload::decode_exact(b"<child xmlns:d='urn:old'/>").unwrap();
        let parent = Parent {
            child: Append(payload),
        };
        let wire = Encoder::new()
            .root_prefix("urn:new", "d")
            .unwrap()
            .to_xml(&parent)
            .unwrap();
        let read = Read::decode_exact(wire.as_bytes()).unwrap();
        assert_eq!(
            read.child.extra.id.name(),
            Name::new("urn:old", "T"),
            "{wire}"
        );
    }
}
