//! Literal labels and message-relative compression pointers (RFC 1035 §3.1 and §4.1.4).

use crate::{DnsError, Result};
use bnb::BuilderError;

/// One part of a name's encoded spelling. The root terminator is implicit.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Label {
    /// The literal octets, including any non-UTF-8 data.
    Literal(Vec<u8>),

    /// The offset of the suffix that completes this name.
    Pointer(CompressionPointer),
}

impl Label {
    /// Start a builder for a literal or pointer label.
    #[must_use]
    pub fn builder() -> LabelBuilder {
        LabelBuilder::default()
    }

    /// Check the representation of this individual label.
    ///
    /// # Errors
    /// A literal must contain 1–63 octets.
    pub fn validate(&self) -> Result<()> {
        if let Self::Literal(bytes) = self {
            Self::check_literal(bytes)?;
        }
        Ok(())
    }

    /// Check the length before allocating or retaining a literal.
    pub(crate) fn check_literal(bytes: &[u8]) -> Result<()> {
        if (1..=63).contains(&bytes.len()) {
            Ok(())
        } else {
            Err(DnsError::NotRepresentable(format!(
                "DNS literal label is {} bytes; expected 1–63",
                bytes.len()
            )))
        }
    }
}

/// Selects the literal or pointer representation for one label.
#[derive(Debug, Default)]
pub struct LabelBuilder {
    /// The representation selected by the caller.
    label: Option<Label>,
}

impl LabelBuilder {
    /// Use the supplied octets verbatim as a single literal label.
    #[must_use]
    pub fn literal(self, bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            label: Some(Label::Literal(bytes.into())),
        }
    }

    /// Use a terminal pointer to a message-relative byte offset.
    #[must_use]
    pub fn pointer(self, pointer: CompressionPointer) -> Self {
        Self {
            label: Some(Label::Pointer(pointer)),
        }
    }

    /// Construct and validate the selected label.
    ///
    /// # Errors
    /// Returns an error for an omitted representation or an invalid literal length.
    pub fn build(self) -> Result<Label> {
        let label = self.label.ok_or(BuilderError::MissingField("label"))?;
        label.validate()?;
        Ok(label)
    }

    /// Preserve the selected representation and enforce its wire limits.
    ///
    /// # Errors
    /// Returns the same local construction errors as [`Self::build`].
    pub fn build_as_specified(self) -> Result<Label> {
        self.build()
    }
}

/// A 14-bit byte offset measured from the beginning of a DNS message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CompressionPointer(u16);

impl CompressionPointer {
    /// Start a builder with the intended target's byte offset.
    #[must_use]
    pub fn builder(offset: usize) -> CompressionPointerBuilder {
        CompressionPointerBuilder { offset }
    }

    /// The target's message-relative byte offset.
    #[must_use]
    pub fn offset(self) -> u16 {
        self.0
    }

    /// Extract the 14-bit offset from a decoded pointer's two wire octets.
    pub(crate) fn from_wire(first: u8, second: u8) -> Self {
        Self(u16::from_be_bytes([first & 0x3f, second]))
    }
}

/// Checks that a message-relative offset fits a compression pointer.
#[derive(Clone, Copy, Debug)]
pub struct CompressionPointerBuilder {
    /// The requested byte offset before narrowing it to 14 bits.
    offset: usize,
}

impl CompressionPointerBuilder {
    /// Build a pointer with a representable offset. The enclosing message owns the target.
    ///
    /// # Errors
    /// Returns an error when the offset exceeds 0x3fff.
    pub fn build(self) -> Result<CompressionPointer> {
        u16::try_from(self.offset)
            .ok()
            .filter(|&offset| offset <= 0x3fff)
            .map(CompressionPointer)
            .ok_or_else(|| {
                DnsError::NotRepresentable(format!(
                    "DNS pointer offset {} exceeds the 14-bit limit",
                    self.offset
                ))
            })
    }

    /// Preserve the supplied offset if it fits the pointer field.
    ///
    /// # Errors
    /// Returns an error when the offset exceeds 0x3fff.
    pub fn build_as_specified(self) -> Result<CompressionPointer> {
        self.build()
    }
}
