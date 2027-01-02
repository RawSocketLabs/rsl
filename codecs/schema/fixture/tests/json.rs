//! Verify that inspection can be requested without publication.
use logical_schema::{Representation, Schema as Describe};

#[wire::codec(json)]
#[derive(Describe)]
struct Entry {
    /// A default on an aliased JSON name.
    #[json(name = "n", default = 9)]
    count: u16,
}

#[test]
fn optional_inspection() {
    let value = wire::json::decode::<Entry>(b"{}").unwrap();
    let graph = Entry::schema();
    let [Representation::Json(fields)] = graph.root().representations() else {
        panic!("expected JSON")
    };
    assert_eq!(fields[0].field, "count");
    assert_eq!(fields[0].key, "n");
    assert_eq!(fields[0].default, Some(u128::from(value.count)));
    assert_eq!(wire::json::encode(&value).unwrap(), br#"{"n":9}"#);
}

#[test]
fn same_spelling_does_not_merge_distinct_declarations() {
    mod a {
        #[derive(logical_schema::Schema)]
        pub(super) struct Source {}
    }
    mod b {
        #[derive(logical_schema::Schema)]
        #[schema(owner = "OtherSource")]
        pub(super) struct Source {}
    }
    #[derive(Describe)]
    struct Both {
        first: a::Source,
        second: b::Source,
    }
    let Both { first, second } = Both {
        first: a::Source {},
        second: b::Source {},
    };
    let _ = (first, second);
    let graph = Both::schema();
    let first = graph.root().field("first").unwrap().ty().definition();
    let second = graph.root().field("second").unwrap().ty().definition();
    assert_ne!(first.id(), second.id());
    assert_eq!(second.owner(), "OtherSource");
}
