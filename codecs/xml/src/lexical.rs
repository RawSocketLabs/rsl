//! Optional XML-specific value representations.
use crate::{
    DecodeError, ElementReader, ElementWriter, EncodeError, XmlDecode, XmlDecodeValue, XmlEncode,
};
use alloc::borrow::Cow;
use core::ops::Deref;

/// XML Schema instance namespace used by the nil marker.
pub const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

/// Explicit nil or a present value. Use `Option<Nullable<T>>` to allow absence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nullable<T> {
    /// An empty element with a true xsi:nil attribute.
    Nil,

    /// Normal element contents, including the empty string.
    Value(T),
}
impl<T: XmlEncode> XmlEncode for Nullable<T> {
    fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
        match self {
            Self::Nil => e.attribute((XSI, "nil"), &true),
            Self::Value(v) => v.xml_encode(e),
        }
    }
}
impl<'de, T: XmlDecode<'de>> XmlDecode<'de> for Nullable<T> {
    fn xml_decode(e: &mut ElementReader<'de, '_>) -> Result<Self, DecodeError> {
        match e.attribute::<bool>((XSI, "nil")) {
            Ok(true) => {
                e.require_empty()?;
                Ok(Self::Nil)
            }
            Ok(false) | Err(DecodeError::Missing) => T::xml_decode(e).map(Self::Value),
            Err(err) => Err(err),
        }
    }
}

/// Original validated element text, including references, comments and CDATA.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawText<'a>(pub(crate) &'a str);
impl<'a> RawText<'a> {
    /// Source spelling between the start and end tags.
    #[must_use]
    pub fn as_str(self) -> &'a str {
        self.0
    }
}
impl<'de: 'a, 'a> XmlDecode<'de> for RawText<'a> {
    fn xml_decode(e: &mut ElementReader<'de, '_>) -> Result<Self, DecodeError> {
        Ok(e.lexical::<Cow<'de, str>>()?.1)
    }
}
impl XmlEncode for RawText<'_> {
    fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
        e.writer.lexical(self.0)
    }
}

/// Output required before a preserved scalar can reuse its original bytes.
enum Spelling<'a> {
    /// Original validated content.
    Original,

    /// A qualified value must bind in the output scope.
    Qualified(&'a crate::QName),

    /// The field explicitly requests another spelling on output.
    Label(&'a str),
}

/// Scalar paired with immutable source spelling. Detached `QName` values rebind on output.
#[derive(Debug, Clone)]
pub struct Preserved<'a, T> {
    /// Parsed value.
    value: T,

    /// Validated source text.
    raw: RawText<'a>,

    /// Validate before reuse and relocate detached qualified names.
    prepare: fn(&T, bool) -> Result<Spelling<'_>, EncodeError>,
}
impl<T: PartialEq> PartialEq for Preserved<'_, T> {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value && self.raw == other.raw
    }
}
impl<T: Eq> Eq for Preserved<'_, T> {}
impl<'a, T> Preserved<'a, T> {
    /// Original spelling.
    #[must_use]
    pub fn raw(&self) -> RawText<'a> {
        self.raw
    }
    /// Discard spelling.
    pub fn into_inner(self) -> T {
        self.value
    }
}
impl<T> Deref for Preserved<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}
impl<'de: 'a, 'a, T: XmlDecodeValue<'de>> XmlDecode<'de> for Preserved<'a, T> {
    fn xml_decode(e: &mut ElementReader<'de, '_>) -> Result<Self, DecodeError> {
        let (value, raw) = e.lexical::<T>()?;
        Ok(Self {
            prepare: |value, check| {
                if check {
                    value.validate_preserved()?;
                }
                if let Some(name) = value.preserved_qname() {
                    return Ok(Spelling::Qualified(name));
                }
                Ok(value
                    .replay_label()?
                    .map_or(Spelling::Original, Spelling::Label))
            },
            value,
            raw,
        })
    }
}
impl<T> XmlEncode for Preserved<'_, T> {
    fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
        match (self.prepare)(&self.value, e.protocol_checks())? {
            Spelling::Qualified(name) => e.text(name),
            Spelling::Label(label) => e.text(label),
            Spelling::Original => self.raw.xml_encode(e),
        }
    }
}

pub(crate) fn cdata(text: &str, limit: usize) -> Result<alloc::string::String, EncodeError> {
    if !text.chars().all(crate::character) {
        return Err(EncodeError::InvalidValue);
    }
    // Bound the serialized spelling before either replacement can allocate.
    if limit != usize::MAX {
        let mut left = limit
            .checked_sub("<![CDATA[]]>".len())
            .and_then(|n| n.checked_sub(text.len()))
            .ok_or(EncodeError::InsufficientCapacity)?;
        for (pattern, replacement) in [("]]>", "]]]]><![CDATA[>"), ("\r", "]]>&#13;<![CDATA[")] {
            for _ in text.matches(pattern) {
                left = left
                    .checked_sub(replacement.len() - pattern.len())
                    .ok_or(EncodeError::InsufficientCapacity)?;
            }
        }
    }
    let body = text
        .replace("]]>", "]]]]><![CDATA[>")
        .replace('\r', "]]>&#13;<![CDATA[");
    Ok(alloc::format!("<![CDATA[{body}]]>"))
}
