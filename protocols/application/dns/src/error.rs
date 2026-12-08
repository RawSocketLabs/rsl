//! The crate error type.

use crate::label::CompressionPointer;
use crate::record::RType;
use crate::{CompressionPolicy, NameSlot};
use bnb::BuilderError;
use thiserror::Error;

/// An error decoding or constructing a DNS message.
///
/// Decode errors from the `bnb` codec are wrapped as [`Codec`](DnsError::Codec) (they
/// already carry a bit offset and field name); the remaining variants cover
/// construction- and resolution-side problems.
#[derive(Error, Debug)]
#[non_exhaustive]
pub enum DnsError {
    /// A wire decode/encode error from the `bnb` codec (carries offset + field).
    #[error("codec error: {0}")]
    Codec(#[from] bnb::BitError),

    /// A compression pointer that could not be followed (loop, or out of range).
    #[error("bad compression pointer: {0}")]
    BadPointer(String),

    /// Resolving the terminal pointer in a standalone name requires its original message.
    #[error("DNS name needs message context for pointer {0:?}")]
    PointerNeedsMessage(CompressionPointer),

    /// An explicit pointer conflicts with an enclosing compression policy.
    #[error(
        "pointer {pointer:?} at label {label_index} conflicts with {policy:?} (field {slot:?})"
    )]
    PointerForbidden {
        /// Message field, when the error is reported in message context.
        slot: Option<NameSlot>,

        /// Requested suffix target.
        pointer: CompressionPointer,

        /// Position of the pointer in this name.
        label_index: usize,

        /// Effective permission at the pointer.
        policy: CompressionPolicy,
    },

    /// The requested offset cannot be referenced at this position in the current layout.
    #[error("invalid compression target {pointer:?} at byte {position} (field {slot:?})")]
    PointerTarget {
        /// Message field, when the error is reported in message context.
        slot: Option<NameSlot>,

        /// Requested target in the message.
        pointer: CompressionPointer,

        /// Current output position.
        position: usize,
    },

    /// An explicit count or length disagrees with the value it describes.
    #[error("{field} is {declared}, expected {actual}")]
    LengthMismatch {
        /// DNS field carrying the explicit value.
        field: &'static str,

        /// Value supplied by the caller.
        declared: u16,

        /// Value derived from the data.
        actual: usize,
    },

    /// A value that cannot be represented on the wire (e.g. a label over 63 bytes, a
    /// character-string over 255). Construction-side only — the parser stays permissive.
    #[error("not representable on the wire: {0}")]
    NotRepresentable(String),

    /// A required builder field was omitted.
    #[error(transparent)]
    Builder(#[from] BuilderError),

    /// The record's declared TYPE and its RDATA identify different wire types.
    #[error("declared record type {declared:?} differs from RDATA type {actual:?}")]
    RecordTypeMismatch {
        /// The type supplied in the resource-record header.
        declared: RType,

        /// The type identified by the RDATA.
        actual: RType,
    },

    /// A semantic validation failure (construction-side; never raised by the parser).
    #[error("validation error: {0}")]
    Validation(String),
}

/// A `Result` specialized to [`DnsError`].
pub type Result<T> = core::result::Result<T, DnsError>;

impl DnsError {
    pub(crate) fn at_name(mut self, field: NameSlot) -> Self {
        match &mut self {
            Self::PointerForbidden { slot, .. } | Self::PointerTarget { slot, .. } => {
                slot.get_or_insert(field);
            }
            _ => {}
        }
        self
    }

    /// Preserve codec errors when adapting construction diagnostics to the wire API.
    pub(crate) fn into_codec(self, at: usize) -> bnb::BitError {
        match self {
            Self::Codec(error) => error,
            error => bnb::BitError::convert(error.to_string(), at),
        }
    }
}
