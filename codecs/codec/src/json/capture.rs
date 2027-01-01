//! Read-only forwarding of validated wire values.
use super::{Decode, DecodeError, Encode, EncodeError, Encoder, Limits};
use alloc::vec::Vec;

/// A typed view retaining every byte of the validated input.
#[derive(Debug)]
pub struct Capture<'de, T> {
    /// Complete original message.
    bytes: &'de [u8],

    /// Read-only decoded view.
    value: T,
}

/// Validate and retain one exact message for forwarding.
///
/// # Errors
/// Returns the same errors as typed decoding.
pub fn capture<'de, T: Decode<'de>>(input: &'de [u8]) -> Result<Capture<'de, T>, DecodeError> {
    Limits::default().capture(input, None)
}

impl Limits {
    /// Retain input under explicit limits, optionally decoding into scratch.
    ///
    /// # Errors
    /// Propagates typed decoding, resource and scratch failures.
    pub fn capture<'de, T: Decode<'de>>(
        &self,
        input: &'de [u8],
        scratch: Option<&'de mut [u8]>,
    ) -> Result<Capture<'de, T>, DecodeError> {
        Ok(Capture {
            value: self.message(input, scratch, true)?.0,
            bytes: input,
        })
    }
}

impl<T> core::ops::Deref for Capture<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}
impl<T> Capture<'_, T> {
    /// Discard the wire representation and take the typed value.
    pub fn into_inner(self) -> T {
        self.value
    }
}
impl<T> Encode for Capture<'_, T> {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        out.replay(self.bytes)
    }
}

/// Complete validated envelope for an unrecognized enum tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unknown(pub(super) Vec<u8>);
impl Unknown {
    /// Original object including extension members.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}
impl Encode for Unknown {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        out.replay(&self.0)
    }
}
