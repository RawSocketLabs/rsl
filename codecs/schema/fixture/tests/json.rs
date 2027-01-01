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
