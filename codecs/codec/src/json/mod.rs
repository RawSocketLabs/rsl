//! Exact JSON messages and handwritten implementations.
//!
//! A handle represents one value. Object and array scopes own the punctuation.
//! Decoding validates unknown fields on skip, including duplicate decoded names.
//!
//! ```
//! use codec::json;
//! let items = json::decode::<Vec<u32>>(b"[7,9]")?;
//! let mut bytes = vec![0];
//! json::encode_into(&items, &mut bytes)?;
//! assert_eq!(bytes, b"\0[7,9]");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod decode;
mod encode;
mod read;

use core::fmt;
pub use decode::{ArrayDecoder, Decode, Decoder, ObjectDecoder, decode};
pub use encode::{ArrayEncoder, Encode, EncodeError, Encoder, ObjectEncoder, encode, encode_into};

/// Operational reader limits. Byte counts refer to UTF-8, after unescaping
/// except for the complete input. Root containers have depth one.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Maximum length of the complete input, including whitespace.
    pub input_bytes: usize,

    /// Total values, including containers and skipped values.
    pub values: usize,

    /// Simultaneously open containers. Also subject to the hard depth cap.
    pub depth: usize,

    /// Members in a single object.
    pub members: usize,

    /// Elements in a single array.
    pub elements: usize,

    /// Decoded bytes in any one string value.
    pub string_bytes: usize,

    /// Decoded bytes in any one key.
    pub key_bytes: usize,

    /// Total keys tracked across open objects.
    pub active_keys: usize,
}

/// Hard recursion ceiling, including when callers raise the operational limit.
const MAX_DEPTH: usize = 64;

impl Default for Limits {
    fn default() -> Self {
        Self {
            input_bytes: 8 * 1024 * 1024,
            values: 100_000,
            depth: MAX_DEPTH,
            members: 4096,
            elements: 100_000,
            string_bytes: 1024 * 1024,
            key_bytes: 4096,
            active_keys: 8192,
        }
    }
}

/// A resource charged by the decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Resource {
    /// Complete input bytes.
    InputBytes,

    /// Total JSON values.
    Values,

    /// Container nesting.
    Depth,

    /// Object members.
    Members,

    /// Array elements.
    Elements,

    /// String payload bytes.
    StringBytes,

    /// Key payload bytes.
    KeyBytes,

    /// Keys across open objects.
    ActiveKeys,
}

/// Reason a JSON value could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// Unexpected end of the input.
    Eof,

    /// Invalid syntax, UTF-8, or escape sequence.
    Syntax,

    /// A different JSON type was requested.
    Expected(&'static str),

    /// The integer exceeds the requested width.
    Overflow,

    /// A name already occurred in the same object.
    DuplicateKey,

    /// A required field was absent.
    MissingField(&'static str),

    /// A callback reported success without consuming its value or container.
    Incomplete,

    /// A second token followed the root.
    Trailing,

    /// Resource and effective upper bound.
    Limit(Resource, usize),

    /// A strict borrowed string would require unescaping.
    NeedsUnescape,
}

/// A JSON error with a zero-based input byte offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeError {
    /// Failure category.
    pub kind: ErrorKind,

    /// Input byte position.
    pub offset: usize,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "JSON {:?} at byte {}", self.kind, self.offset)
    }
}

impl core::error::Error for DecodeError {}

/// Unsigned literals accepted in generated field defaults.
#[doc(hidden)]
pub trait UnsignedDefault: PartialEq {
    /// Maximum representable default.
    const MAX: u128;
    /// Convert a range-checked default.
    fn from_default(value: u128) -> Self;
}

macro_rules! defaults {
    ($($ty:ty),*) => {$(
        impl UnsignedDefault for $ty {
            const MAX: u128 = <$ty>::MAX as u128;
            fn from_default(value: u128) -> Self {
                Self::try_from(value).expect("range checked JSON default")
            }
        }
        impl UnsignedDefault for Option<$ty> {
            const MAX: u128 = <$ty>::MAX as u128;
            fn from_default(value: u128) -> Self {
                Some(<$ty>::from_default(value))
            }
        }
    )*};
}
defaults!(u8, u16, u32, u64, u128);
