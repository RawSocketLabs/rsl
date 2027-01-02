//! Scalar shorthand must preserve all three independent parts of a case.
#![cfg(feature = "derive")]

use codec::{
    Case, Cases,
    Input::{Number, String},
};

/// Expected values can differ from their input and output numbers.
#[derive(Debug, PartialEq)]
struct Unit(u128);

impl Unit {
    const fn new(value: u128) -> Self {
        Self(value)
    }

    #[codec::cases(Self::new)]
    const CASES: Cases<Self> = Cases::new()
        .accept_canonical(7, 8, "7 ")
        .reject("7")
        .accept("007", 8)
        .canonical("007", "7")
        .accept(12_500, 12_500)
        .accept(340282366920938463463374607431768211455, u128::MAX)
        .reject(Number(" 0 "));
}

#[test]
fn literal_cases_match_the_explicit_builder() {
    assert_eq!(
        Unit::CASES.as_slice(),
        &[
            Case::Accept(Number("7"), Unit(8)),
            Case::Canonical(Number("7"), "7 "),
            Case::Reject(String("7")),
            Case::Accept(String("007"), Unit(8)),
            Case::Canonical(String("007"), "7"),
            Case::Accept(Number("12500"), Unit(12_500)),
            Case::Accept(
                Number("340282366920938463463374607431768211455"),
                Unit(u128::MAX)
            ),
            Case::Reject(Number(" 0 ")),
        ]
    );
}

#[test]
fn accepts_a_generic_constructor_path() {
    #[derive(Debug, PartialEq)]
    struct Value<T>(T);

    impl<T> Value<T> {
        const fn new(value: T) -> Self {
            Self(value)
        }
    }

    #[codec::cases(Value::<u8>::new)]
    const CASES: Cases<Value<u8>> = Cases::new().accept(7, 8);
    assert_eq!(CASES.as_slice(), &[Case::Accept(Number("7"), Value(8))]);
}
