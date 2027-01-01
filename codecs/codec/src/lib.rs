//! Format-specific codecs. Enable the `json` feature for JSON value handles.
#![no_std]
#![forbid(unsafe_code)]

#[cfg(feature = "json")]
extern crate alloc;

#[cfg(feature = "json")]
pub mod json;
