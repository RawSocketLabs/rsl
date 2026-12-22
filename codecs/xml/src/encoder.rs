//! Document formatting preferences.
use crate::{EncodeError, Writer, XML, XMLNS, XmlElement, XmlEncode, character, ncname};
use alloc::{string::String, vec::Vec};

/// Reusable output settings. The default is compact XML with no declaration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct Encoder {
    /// Include a UTF-8 declaration.
    pub(crate) declaration: bool,

    /// Spaces per level for element-only content.
    pub(crate) indent: u8,

    /// Emit separate start and end tags for empty elements.
    pub(crate) expand: bool,

    /// Encode boolean scalars as 1 or 0.
    pub(crate) numeric: bool,

    /// Explicit preferred prefixes by URI.
    pub(crate) prefixes: Vec<(String, String)>,
}

impl Encoder {
    /// Begin with compact defaults.
    pub fn new() -> Self {
        Self::default()
    }
    /// Include the XML 1.0 UTF-8 declaration.
    pub fn declaration(mut self, enabled: bool) -> Self {
        self.declaration = enabled;
        self
    }
    /// Indent element-only content. Zero disables indentation.
    pub fn indent(mut self, spaces: u8) -> Self {
        self.indent = spaces;
        self
    }
    /// Use paired tags even for empty elements.
    pub fn expand_empty(mut self, expand: bool) -> Self {
        self.expand = expand;
        self
    }
    /// Emit boolean scalars as 1 and 0.
    pub fn numeric_booleans(mut self, enabled: bool) -> Self {
        self.numeric = enabled;
        self
    }
    /// Select a nonempty prefix for a namespace URI.
    /// # Errors
    /// Rejects duplicate, reserved or invalid bindings.
    pub fn prefix(mut self, uri: &str, prefix: &str) -> Result<Self, EncodeError> {
        if !ncname(prefix)
            || prefix
                .get(..3)
                .is_some_and(|p| p.eq_ignore_ascii_case("xml"))
            || matches!(uri, "" | XML | XMLNS)
            || !uri.chars().all(character)
            || self.prefixes.iter().any(|(u, p)| u == uri || p == prefix)
        {
            return Err(EncodeError::InvalidValue);
        }
        self.prefixes.push((uri.into(), prefix.into()));
        Ok(self)
    }
    /// Append one document. Roll back the buffer on error.
    /// # Errors
    /// Reports invalid values, failed encoding and incompatible exact replay.
    pub fn encode_into<T: XmlElement + XmlEncode>(
        &self,
        value: &T,
        out: &mut Vec<u8>,
    ) -> Result<(), EncodeError> {
        let base = out.len();
        let mut writer = Writer::configured(out, self.clone());
        value
            .encode_document(&mut writer)
            .and_then(|()| Ok(writer.finish()?))
            .inspect_err(|_| out.truncate(base))
    }
    /// Encode a document to a fresh byte buffer.
    /// # Errors
    /// Propagates encoding failures.
    pub fn to_vec<T: XmlElement + XmlEncode>(&self, value: &T) -> Result<Vec<u8>, EncodeError> {
        let mut out = Vec::new();
        self.encode_into(value, &mut out)?;
        Ok(out)
    }
    /// Encode a UTF-8 document.
    /// # Errors
    /// Propagates encoding failures.
    pub fn to_xml<T: XmlElement + XmlEncode>(&self, value: &T) -> Result<String, EncodeError> {
        String::from_utf8(self.to_vec(value)?).map_err(|_| EncodeError::InvalidValue)
    }
}
