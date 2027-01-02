//! Format-specific codecs. Enable the `json` feature for JSON value handles.
#![no_std]
#![forbid(unsafe_code)]

pub use codec_examples::{Case, Cases, Example, Examples, Input, accept, canonical, reject};
#[doc(hidden)]
pub use codec_examples::{JsonParser, ParserExamples, Reader as CaseReader};

#[cfg(feature = "json")]
extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

#[cfg(feature = "json")]
pub mod json;

#[cfg(feature = "derive")]
pub use codec_macros::codec;

#[doc(hidden)]
#[cfg(feature = "derive")]
pub use codec_macros::{__ExternalJson, __JsonMapping};

/// Prefer the inherent comparison when the concrete enum still supports it.
#[doc(hidden)]
pub struct Compare<'a, T>(pub &'a T);

impl<T: PartialEq> Compare<'_, T> {
    /// Compare decoded meanings independently of the writer.
    #[doc(hidden)]
    pub fn matches(&self, other: &T) -> Result<bool, &'static str> {
        Ok(self.0 == other)
    }
}

/// Fallback for existing enums without equality. Fail closed for historical checks.
#[doc(hidden)]
pub trait MissingEquality<T> {
    /// No logical comparison is available.
    fn matches(&self, other: &T) -> Result<bool, &'static str>;
}

impl<T> MissingEquality<T> for Compare<'_, T> {
    fn matches(&self, _: &T) -> Result<bool, &'static str> {
        Err("historical enum examples require PartialEq")
    }
}
