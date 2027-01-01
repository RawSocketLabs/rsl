//! Check diagnostics at the declaration site.
#![cfg(feature = "derive")]

#[test]
fn invalid_declarations() {
    trybuild::TestCases::new().compile_fail("tests/ui/*.rs");
}
