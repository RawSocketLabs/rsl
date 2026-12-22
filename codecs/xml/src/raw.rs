//! Validated XML held by an open element choice.
use crate::{ElementWriter, EncodeError, Name, XmlEncode};
use alloc::{string::String, vec::Vec};

/// An owned, opaque subtree decoded by an element choice's `#[xml(other)]`.
/// Inherited namespace bindings travel with the subtree. Only the parser can
/// construct one, so the writer can reuse its markup without escaping it twice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawElement {
    /// Source spelling, including any prefix.
    pub(crate) qualified: String,

    /// Resolved namespace URI.
    pub(crate) namespace: String,

    /// Assignments and effective namespace declarations.
    pub(crate) attributes: Vec<u8>,

    /// Validated inner markup.
    pub(crate) body: Vec<u8>,
}
impl RawElement {
    /// Expanded name of the retained element.
    #[must_use]
    pub fn name(&self) -> Name<'_> {
        Name::new(
            &self.namespace,
            self.qualified
                .split_once(':')
                .map_or(&self.qualified, |p| p.1),
        )
    }
}
impl XmlEncode for RawElement {
    fn xml_encode(&self, out: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
        if out.name() != self.name() {
            return Err(EncodeError::UnmatchedOwner);
        }
        out.writer
            .restore(&self.qualified, &self.attributes, &self.body)
    }
}
