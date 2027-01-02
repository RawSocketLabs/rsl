//! Check diagnostics at the declaration site.
#![cfg(feature = "derive")]

#[test]
fn invalid_declarations() {
    trybuild::TestCases::new().compile_fail("tests/ui/*.rs");
}

#[test]
fn constructor_without_codec() {
    #[derive(Debug, schema::TryFrom, schema::Schema)]
    #[schema(min = 255)]
    struct Maximum(u8);
    assert_eq!(Maximum::try_from(254).unwrap_err().minimum, 255);
    assert_eq!(Maximum::try_from(255).unwrap().0, 255);
    assert!(<Maximum as schema::Schema>::REPRESENTATIONS.is_empty());
}
