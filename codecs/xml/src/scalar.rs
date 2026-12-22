//! Scalar codecs operate on logical text. XML escaping belongs to the writer.
use crate::{EncodeError, space};
use alloc::{borrow::Cow, string::String};
use core::fmt;

/// Failure to represent a scalar in the requested Rust type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ValueError {
    /// Invalid spelling or value out of range.
    Invalid,

    /// Normalization or concatenation required owned storage.
    BorrowRequired,
}

impl fmt::Display for ValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Invalid => "invalid XML scalar",
            Self::BorrowRequired => "XML scalar requires owned storage",
        })
    }
}
impl core::error::Error for ValueError {}

/// Destination for unescaped scalar text.
pub struct ValueWriter<'a> {
    /// Prefer numeric boolean spelling.
    pub(crate) numeric: bool,

    /// Accumulate a single value before quoting it in context.
    text: &'a mut String,
}
impl<'a> ValueWriter<'a> {
    /// Append to caller-owned storage.
    pub fn new(text: &'a mut String) -> Self {
        Self {
            text,
            numeric: false,
        }
    }

    /// Append unescaped text.
    pub fn push_str(&mut self, text: &str) {
        self.text.push_str(text);
    }
}

impl fmt::Write for ValueWriter<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.push_str(s);
        Ok(())
    }
}

/// Encode a single attribute, text value or list item.
pub trait XmlEncodeValue {
    /// Append logical text without XML escaping.
    /// # Errors
    /// Returns an error for an unrepresentable value.
    fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), EncodeError>;
}

/// Parse one decoded logical value, borrowing unchanged input where possible.
pub trait XmlDecodeValue<'de>: Sized {
    /// Retention requested when this scalar is read inside another element.
    /// Structural settings and extension dispatch belong to the owning element.
    fn value_config() -> crate::Config {
        crate::Config::new()
    }

    /// Convert normalized text.
    /// # Errors
    /// Returns an error for invalid values or unavailable borrows.
    fn decode_value(text: Cow<'de, str>) -> Result<Self, ValueError>;
}

impl XmlEncodeValue for str {
    fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), EncodeError> {
        out.push_str(self);
        Ok(())
    }
}
impl<T: XmlEncodeValue + ?Sized> XmlEncodeValue for &T {
    fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), EncodeError> {
        (**self).encode_value(out)
    }
}
impl XmlEncodeValue for String {
    fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), EncodeError> {
        self.as_str().encode_value(out)
    }
}
impl XmlEncodeValue for Cow<'_, str> {
    fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), EncodeError> {
        self.as_ref().encode_value(out)
    }
}
impl<'de: 'a, 'a> XmlDecodeValue<'de> for &'a str {
    fn decode_value(text: Cow<'de, str>) -> Result<Self, ValueError> {
        match text {
            Cow::Borrowed(s) => Ok(s),
            Cow::Owned(_) => Err(ValueError::BorrowRequired),
        }
    }
}
impl<'de: 'a, 'a> XmlDecodeValue<'de> for Cow<'a, str> {
    fn decode_value(text: Cow<'de, str>) -> Result<Self, ValueError> {
        Ok(text)
    }
}
impl XmlDecodeValue<'_> for String {
    fn decode_value(text: Cow<'_, str>) -> Result<Self, ValueError> {
        Ok(text.into_owned())
    }
}
impl XmlEncodeValue for bool {
    fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), EncodeError> {
        out.push_str(match (*self, out.numeric) {
            (true, false) => "true",
            (false, false) => "false",
            (true, true) => "1",
            (false, true) => "0",
        });
        Ok(())
    }
}
impl XmlDecodeValue<'_> for bool {
    fn decode_value(text: Cow<'_, str>) -> Result<Self, ValueError> {
        match text.trim_matches(space) {
            "true" | "1" => Ok(true),
            "false" | "0" => Ok(false),
            _ => Err(ValueError::Invalid),
        }
    }
}

macro_rules! integers {
    ($($ty:ty),+) => {$(
        impl XmlEncodeValue for $ty {
            fn encode_value(&self,out:&mut ValueWriter<'_>)->Result<(),EncodeError>{
                use core::fmt::Write;
                write!(out,"{self}").map_err(|_|EncodeError::InvalidValue)
            }
        }
        impl XmlDecodeValue<'_> for $ty {
            fn decode_value(text:Cow<'_,str>)->Result<Self,ValueError>{
                text.trim_matches(space).parse().map_err(|_|ValueError::Invalid)
            }
        }
    )+};
}
integers!(
    u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize
);
