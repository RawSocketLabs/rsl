//! Shared conventions for declarative mappings.
use crate::{DecodeError, ElementReader, ElementWriter, EncodeError, XmlDecode, XmlEncode};
use alloc::{borrow::Cow, string::String};

/// Spelling for inferred element and attribute names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Case {
    /// Preserve Rust spelling.
    #[default]
    Original,

    /// Capitalize each underscore-separated word.
    Pascal,
}
impl Case {
    #[doc(hidden)]
    #[must_use]
    pub const fn select(self, original: &'static str, pascal: &'static str) -> &'static str {
        match self {
            Self::Original => original,
            Self::Pascal => pascal,
        }
    }
}

/// Reusable structural defaults for `#[xml(config = ...)]`.
#[derive(Clone, Copy, Debug, Default)]
#[must_use]
pub struct Config {
    /// Unspecified settings inherit from the enclosing codec.
    pub(crate) policy: crate::policy::Policy,

    /// Namespace for the root and its named children.
    pub ns: &'static str,

    /// Child and variant spelling.
    pub children: Case,

    /// Attribute spelling.
    pub attributes: Case,
}
impl Config {
    /// Start with exact spelling and unqualified names.
    pub const fn new() -> Self {
        Self {
            policy: crate::policy::Policy::EMPTY,
            ns: "",
            children: Case::Original,
            attributes: Case::Original,
        }
    }
    /// Set the namespace URI.
    pub const fn namespace(mut self, ns: &'static str) -> Self {
        self.ns = ns;
        self
    }
    /// Set child and variant spelling.
    pub const fn rename_all(mut self, case: Case) -> Self {
        self.children = case;
        self
    }
    /// Set attribute spelling.
    pub const fn rename_all_attributes(mut self, case: Case) -> Self {
        self.attributes = case;
        self
    }
}

/// A missing or out-of-bounds field in a generated builder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuilderError(pub &'static str);
impl core::fmt::Display for BuilderError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "missing or invalid field {}", self.0)
    }
}
impl core::error::Error for BuilderError {}

// Only built-ins opt in. Domain types may implement distinct content and scalar codecs.
macro_rules! integer_content {
    ($($ty:ty),*)=>{$(
        impl XmlEncode for $ty{
            fn xml_encode(&self,e:&mut ElementWriter<'_>)->Result<(),EncodeError>{
                e.writer.text(self.format_into(&mut core::fmt::NumBuffer::new()))
            }
        }
        impl<'de> XmlDecode<'de> for $ty{
            fn xml_decode(e:&mut ElementReader<'de,'_>)->Result<Self,DecodeError>{e.text()}
        }
    )*}
}
integer_content!(
    u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize
);

impl XmlEncode for bool {
    fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
        e.writer
            .text(crate::scalar::boolean_text(*self, e.numeric_booleans()))
    }
}
impl<'de> XmlDecode<'de> for bool {
    fn xml_decode(e: &mut ElementReader<'de, '_>) -> Result<Self, DecodeError> {
        e.text()
    }
}

// Strings already hold logical text. Escape them directly, regardless of length.
impl XmlEncode for String {
    fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
        e.writer.text(self)
    }
}
impl<'de> XmlDecode<'de> for String {
    fn xml_decode(e: &mut ElementReader<'de, '_>) -> Result<Self, DecodeError> {
        e.text()
    }
}
macro_rules! borrowed {
    ($ty:ty) => {
        impl<'a> XmlEncode for $ty {
            fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
                e.writer.text(self)
            }
        }
        impl<'de: 'a, 'a> XmlDecode<'de> for $ty {
            fn xml_decode(e: &mut ElementReader<'de, '_>) -> Result<Self, DecodeError> {
                e.text()
            }
        }
    };
}
borrowed!(&'a str);
borrowed!(Cow<'a, str>);
