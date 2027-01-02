//! Format-specific codecs. Enable the `json` feature for JSON value handles.
#![no_std]
#![forbid(unsafe_code)]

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
