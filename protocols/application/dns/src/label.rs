//! Literal labels and message-relative compression pointers (RFC 1035 §3.1 and §4.1.4).

use crate::compression::{Compatible, Flexible, LiteralOutput, NoPointer, WithPointer};
use crate::{CompressionPolicy, DnsError, Result};
use bnb::BuilderError;
use std::marker::PhantomData;

/// One part of a name's encoded spelling. The root terminator is implicit.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Label {
    /// The literal octets, including any non-UTF-8 data.
    Literal {
        /// Literal octets carried by this label.
        bytes: Vec<u8>,

        /// Compression permission for this occurrence.
        policy: CompressionPolicy,
    },

    /// The offset of the suffix that completes this name.
    Pointer {
        /// Message-relative suffix reference.
        target: CompressionPointer,

        /// Compression permission for this occurrence.
        policy: CompressionPolicy,
    },
}

impl Label {
    /// A literal with default compression permission.
    #[must_use]
    pub fn literal(bytes: impl Into<Vec<u8>>) -> Self {
        Self::Literal {
            bytes: bytes.into(),
            policy: CompressionPolicy::Allow,
        }
    }

    /// A pointer with default compression permission.
    #[must_use]
    pub fn pointer(target: CompressionPointer) -> Self {
        Self::Pointer {
            target,
            policy: CompressionPolicy::Allow,
        }
    }

    /// The compression permission attached to this label.
    #[must_use]
    pub fn compression_policy(&self) -> CompressionPolicy {
        match self {
            Self::Literal { policy, .. } | Self::Pointer { policy, .. } => *policy,
        }
    }

    pub(crate) fn set_policy(&mut self, permission: CompressionPolicy) {
        match self {
            Self::Literal { policy, .. } | Self::Pointer { policy, .. } => *policy = permission,
        }
    }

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
        self.check_structure()?;
        if let Self::Pointer { target, policy } = self {
            if *policy != CompressionPolicy::Allow {
                return Err(DnsError::PointerForbidden {
                    slot: None,
                    pointer: *target,
                    label_index: 0,
                    policy: *policy,
                });
            }
        }
        Ok(())
    }

    pub(crate) fn check_structure(&self) -> Result<()> {
        if let Self::Literal { bytes, .. } = self {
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
pub struct LabelBuilder<P = Flexible, T = NoPointer> {
    /// The representation selected by the caller.
    label: Option<Label>,

    /// Permission applied when the label is built.
    policy: CompressionPolicy,

    /// Compression and representation choices known to the type checker.
    state: PhantomData<(P, T)>,
}

impl<P, T> LabelBuilder<P, T> {
    fn state<A, B>(self, policy: CompressionPolicy) -> LabelBuilder<A, B> {
        LabelBuilder {
            label: self.label,
            policy,
            state: PhantomData,
        }
    }

    /// Statically require literal output.
    #[must_use]
    pub fn literal_only(self) -> LabelBuilder<LiteralOutput, T> {
        self.state(CompressionPolicy::LiteralOnly)
    }

    /// Exclude this label from compression and suffix targets.
    #[must_use]
    pub fn never_compress(self) -> LabelBuilder<LiteralOutput, T> {
        self.state(CompressionPolicy::Never)
    }

    /// Use the supplied octets verbatim as a single literal label.
    #[must_use]
    pub fn literal(mut self, bytes: impl Into<Vec<u8>>) -> LabelBuilder<P, NoPointer> {
        self.label = Some(Label::literal(bytes));
        let policy = self.policy;
        self.state(policy)
    }

    /// Select an explicit terminal pointer.
    #[must_use]
    pub fn pointer(mut self, pointer: CompressionPointer) -> LabelBuilder<P, WithPointer> {
        self.label = Some(Label::pointer(pointer));
        let policy = self.policy;
        self.state(policy)
    }

    /// Apply a runtime-selected compression permission.
    #[must_use]
    pub fn compression_policy(self, policy: CompressionPolicy) -> LabelBuilder<Flexible, T> {
        self.state(policy)
    }

    /// Preserve the selected representation and enforce its wire limits.
    ///
    /// # Errors
    /// Reports a missing representation or invalid literal length.
    pub fn build_as_specified(self) -> Result<Label> {
        let mut label = self.label.ok_or(BuilderError::MissingField("label"))?;
        label.set_policy(self.policy);
        label.check_structure()?;
        Ok(label)
    }
}

impl<P, T> LabelBuilder<P, T>
where
    (P, T): Compatible,
{
    /// Construct and validate the selected label.
    ///
    /// # Errors
    /// Reports a missing representation, an invalid length or a forbidden pointer.
    pub fn build(self) -> Result<Label> {
        let label = self.build_as_specified()?;
        label.validate()?;
        Ok(label)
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
