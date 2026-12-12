//! Inherent builder methods shared by protocol wire types.

#![no_std]
#![forbid(unsafe_code)]

/// Add the explicit wire construction method to an existing field builder.
///
/// The assembly method supplies defaults and reports missing fields. Use `build`
/// when it already enforces the wire constraints, or a private assembly method
/// and an explicit representation check when full validation also enforces policy.
/// The error type accepts failures from both operations through `From`.
#[macro_export]
macro_rules! wire_builder {
    ($builder:ty => $wire:ty, $error:ty, $assemble:ident $(, $check:ident)?) => {
        impl $builder {
            /// Build the wire value with the supplied field choices.
            ///
            /// # Errors
            /// Returns an error for missing fields or a failed representation check.
            pub fn build_as_specified(self) -> ::core::result::Result<$wire, $error> {
                let value = self.$assemble()?;
                $(value.$check()?;)?
                ::core::result::Result::Ok(value)
            }
        }
    };
}
