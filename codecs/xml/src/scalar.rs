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

    /// This value needs an element's namespace bindings.
    MissingNamespaceContext,

    /// A lexical `QName` uses an undeclared prefix.
    UnboundPrefix,
}

impl fmt::Display for ValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MissingNamespaceContext => "missing namespace context",
            Self::UnboundPrefix => "unbound QName prefix",
            Self::Invalid => "invalid XML scalar",
            Self::BorrowRequired => "XML scalar requires owned storage",
        })
    }
}
impl core::error::Error for ValueError {}

/// Staging storage for one scalar, large enough for decimal `i128::MIN`.
struct Inline {
    /// Complete UTF-8 strings occupy the initialized prefix.
    bytes: [u8; 40],

    /// End of the last complete string.
    used: usize,
}
impl Inline {
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.used]).expect("only complete strings are appended")
    }
}

/// Destination for unescaped scalar text.
pub struct ValueWriter<'a> {
    /// Prefer numeric boolean spelling.
    pub(crate) numeric: bool,

    /// Bypass protocol validation when explicitly requested by the encoder.
    pub(crate) as_specified: bool,

    /// Caller storage or the overflow buffer for a staged scalar.
    text: &'a mut String,

    /// Present until a staged value exceeds the inline capacity.
    inline: Option<&'a mut Inline>,

    /// Lazy planning keeps plain scalars independent of namespace lookups.
    pub(crate) tokens: Option<&'a mut crate::qname::Tokens>,
}
impl<'a> ValueWriter<'a> {
    /// Append to caller-owned storage.
    pub fn new(text: &'a mut String) -> Self {
        Self {
            text,
            numeric: false,
            as_specified: false,
            inline: None,
            tokens: None,
        }
    }

    /// Whether the encoder requests protocol validation for this scalar.
    #[must_use]
    pub fn protocol_checks(&self) -> bool {
        !self.as_specified
    }

    /// Stage one scalar so that a failed codec cannot emit partial output.
    pub(crate) fn render<T: XmlEncodeValue + ?Sized>(
        value: &T,
        writer: &mut dyn crate::encode::Contents,
        emit: impl FnOnce(
            &mut dyn crate::encode::Contents,
            &str,
            crate::qname::Declarations,
        ) -> Result<(), EncodeError>,
    ) -> Result<(), EncodeError> {
        if let Some(text) = value.borrowed_text() {
            return emit(writer, text, alloc::vec::Vec::new());
        }
        let mut buffer = Inline {
            bytes: [0; 40],
            used: 0,
        };
        let mut overflow = String::new();
        let mut tokens = crate::qname::Tokens::default();
        let options = writer.options();
        let mut out = ValueWriter {
            text: &mut overflow,
            numeric: options.numeric,
            as_specified: options.validation == crate::encoder::Validation::AsSpecified,
            tokens: Some(&mut tokens),
            inline: Some(&mut buffer),
        };
        value.encode_value(&mut out)?;
        let inline = out.inline.is_some();
        if tokens.is_empty() {
            return emit(
                writer,
                if inline { buffer.as_str() } else { &overflow },
                alloc::vec::Vec::new(),
            );
        }
        if inline {
            overflow.push_str(buffer.as_str());
        }
        let mut plan = None;
        tokens.expand(writer, &mut plan, &mut overflow)?;
        if crate::invalid_character(&overflow).is_some() {
            return Err(EncodeError::InvalidValue);
        }
        emit(writer, &overflow, plan.unwrap().pending)
    }

    /// Append a `QName`, planning any declarations on the scalar owner.
    /// # Errors
    /// Requires an element context and a valid, representable expanded name.
    pub fn qname(&mut self, name: crate::Name<'_>) -> Result<(), EncodeError> {
        let value = crate::QName::try_from(name).map_err(|_| EncodeError::InvalidValue)?;
        self.resolved(&value)
    }
    pub(crate) fn resolved(&mut self, value: &crate::QName) -> Result<(), EncodeError> {
        let at = self.inline.as_ref().map_or(self.text.len(), |b| b.used);
        self.tokens
            .as_mut()
            .ok_or(EncodeError::MissingNamespaceContext)?
            .add(at, value);
        self.push_str(value.name().local);
        Ok(())
    }

    /// Append unescaped text.
    pub fn push_str(&mut self, text: &str) {
        if let Some(buffer) = self.inline.as_mut() {
            let remaining = &mut buffer.bytes[buffer.used..];
            if text.len() <= remaining.len() {
                remaining[..text.len()].copy_from_slice(text.as_bytes());
                buffer.used += text.len();
                return;
            }
            self.text.reserve(buffer.used + text.len());
            self.text.push_str(buffer.as_str());
            self.inline = None;
        }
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
    /// Borrow complete logical text when its spelling is independent of encoder settings.
    /// Returning `Some` skips `encode_value` for staged scalars. Only opt in when
    /// encoding cannot fail, requires no namespace bindings and emits exactly this
    /// text. XML character checks and escaping still apply. Lists may call
    /// `encode_value` directly.
    fn borrowed_text(&self) -> Option<&str> {
        None
    }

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

    /// Convert logical text in its owning element's namespace context.
    /// # Errors
    /// Reports invalid values or namespace bindings.
    fn decode_value_in(
        text: Cow<'de, str>,
        _scope: crate::ValueScope<'_>,
    ) -> Result<Self, ValueError> {
        Self::decode_value(text)
    }

    /// Check protocol rules before reusing this scalar's original spelling.
    /// # Errors
    /// Returns the same validation error as encoding the scalar directly.
    fn validate_preserved(&self) -> Result<(), EncodeError> {
        Ok(())
    }

    /// Regenerate a directional text label instead of replaying its input spelling.
    #[doc(hidden)]
    fn replay_label(&self) -> Result<Option<&str>, EncodeError> {
        Ok(None)
    }

    /// Supply the semantic `QName` for safe relocation of preserved spelling.
    fn preserved_qname(&self) -> Option<&crate::QName> {
        None
    }
}

impl XmlEncodeValue for str {
    fn borrowed_text(&self) -> Option<&str> {
        Some(self)
    }

    fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), EncodeError> {
        out.push_str(self);
        Ok(())
    }
}
impl<T: XmlEncodeValue + ?Sized> XmlEncodeValue for &T {
    fn borrowed_text(&self) -> Option<&str> {
        (**self).borrowed_text()
    }

    fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), EncodeError> {
        (**self).encode_value(out)
    }
}
impl XmlEncodeValue for String {
    fn borrowed_text(&self) -> Option<&str> {
        Some(self)
    }

    fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), EncodeError> {
        self.as_str().encode_value(out)
    }
}
impl XmlEncodeValue for Cow<'_, str> {
    fn borrowed_text(&self) -> Option<&str> {
        Some(self)
    }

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
pub(crate) fn boolean_text(value: bool, numeric: bool) -> &'static str {
    match (value, numeric) {
        (true, false) => "true",
        (false, false) => "false",
        (true, true) => "1",
        (false, true) => "0",
    }
}

impl XmlEncodeValue for bool {
    fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), EncodeError> {
        out.push_str(boolean_text(*self, out.numeric));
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
                out.push_str(self.format_into(&mut fmt::NumBuffer::new()));
                Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn assert_borrowed<T: XmlEncodeValue + ?Sized>(value: &T, source: &str) {
        let mut bytes = Vec::new();
        let mut writer = crate::Writer::new(&mut bytes);
        ValueWriter::render(value, &mut writer, |_, text, declarations| {
            assert_eq!(declarations, []);

            // A staged copy, even one in inline storage, has a different address.
            assert!(core::ptr::eq(text, source));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn string_rendering_keeps_the_original_storage_across_the_spill_boundary() {
        for size in [1, 39, 40, 41, 4096] {
            let text = "x".repeat(size);
            assert_borrowed(&text, &text);
            assert_borrowed(text.as_str(), &text);
            assert_borrowed(&text.as_str(), &text);
            assert_borrowed(&Cow::Borrowed(text.as_str()), &text);
            let owned: Cow<'_, str> = Cow::Owned(text);
            assert_borrowed(&owned, &owned);
        }
    }
}
