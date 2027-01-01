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
