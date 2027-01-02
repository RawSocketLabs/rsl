//! Logical publication without a codec dependency.
use contract::contract;

#[contract(version = 1)]
struct Reading {
    /// Temperature in kelvin.
    #[field(id = 1, unit = "K")]
    temperature: u16,
}

#[test]
fn logical_only() {
    let value = Reading { temperature: 300 };
    assert_eq!(value.temperature, 300);
    let export = ReadingContract::descriptor();
    assert!(export.covered.is_empty());
    assert_eq!(
        export.graph.root().field("temperature").unwrap().unit(),
        Some("K")
    );
}

#[test]
fn const_examples_preserve_owned_values_and_hide_unused_slots() {
    use contract::{Examples, accept, canonical, reject};

    const CASES: Examples<String, 4> = Examples::new()
        .accept_canonical("", String::new(), r#"{"value":""}"#)
        .reject("bad");
    assert_eq!(
        CASES.as_slice(),
        &[
            accept("", String::new()),
            canonical("", r#"{"value":""}"#),
            reject("bad"),
        ]
    );
    assert_eq!(Examples::<String, 0>::new().as_slice(), &[]);
}
