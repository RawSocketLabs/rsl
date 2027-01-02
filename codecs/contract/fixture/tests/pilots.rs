//! Independent XML and bnb wire fixtures.
use published::schema::{Representation, Schema, XmlLocation, counted};
use xml::xml;

#[xml]
#[derive(Debug, PartialEq, Schema)]
struct Source {
    /// Origin identifier.
    #[xml(attribute)]
    id: u32,

    /// Sequence number.
    sequence: u16,

    /// Local state with no XML representation.
    #[xml(skip)]
    cache: u32,
}

#[test]
fn xml_attribute_and_child() {
    let wire = br#"<Source id="7"><sequence>42</sequence></Source>"#;
    let value = Source::decode_exact(wire).unwrap();
    assert_eq!(
        value,
        Source {
            id: 7,
            sequence: 42,
            cache: 0
        }
    );
    assert_eq!(value.to_xml().unwrap().as_bytes(), wire);
}

#[counted]
#[bnb::bin(big)]
#[derive(Debug, PartialEq, Schema)]
struct Frame {
    /// On-wire byte count only.
    #[br(temp)]
    #[bw(calc = u8::try_from(self.payload.len()).map_err(|_| bnb::BitError::count_out_of_range(self.payload.len(),8,0))?)]
    count: u8,

    /// Actual stored bytes.
    #[br(count = count)]
    payload: Vec<u8>,
}

#[test]
fn bnb_temporary_count() {
    let wire = [3, 0xde, 0xad, 0xbe];
    let value = Frame::decode_exact(&wire).unwrap();
    assert_eq!(
        value,
        Frame {
            payload: vec![0xde, 0xad, 0xbe]
        }
    );
    assert_eq!(value.to_bytes().unwrap(), wire);
    assert!(Frame::decode_exact(&wire[..3]).is_err());
    assert!(
        Frame {
            payload: vec![0; 256]
        }
        .to_bytes()
        .is_err()
    );
}

#[test]
fn wire_metadata_keeps_only_stored_members_in_the_logical_graph() {
    let xml = Source::schema();
    assert!(xml.root().field("cache").is_some());
    let [Representation::Xml(fields)] = xml.root().representations() else {
        panic!()
    };
    assert_eq!(
        *fields,
        &[
            ("id", XmlLocation::Attribute),
            ("sequence", XmlLocation::Child)
        ]
    );
    let graph = Frame::schema();
    let root = graph.root();
    assert_eq!(root.fields().count(), 1);
    assert!(root.field("count").is_none());
    assert!(root.field("payload").is_some());
    assert!(matches!(
        root.representations(),
        [Representation::Counted {
            count: "count",
            bits: 8,
            field: "payload"
        }]
    ));
}
