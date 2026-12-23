use crate::{Error, Name, ValueError};
use core::fmt;

/// How a candidate accepts an expanded element name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Match {
    /// Explicitly declared name.
    Exact,

    /// Catch-all if no exact match exists.
    Fallback,

    /// Cannot consume this element.
    None,
}
impl Match {
    /// Select the unique highest-ranked candidate in declaration order.
    /// # Errors
    /// Returns an ambiguity error for ties at the winning rank.
    pub fn select(
        candidates: impl IntoIterator<Item = Self>,
    ) -> Result<Option<usize>, DecodeError> {
        let mut best = Self::None;
        let mut index = None;
        let mut tied = false;
        for (i, m) in candidates.into_iter().enumerate() {
            if m == Self::None || (best == Self::Exact && m == Self::Fallback) {
                continue;
            }
            tied = m == best;
            best = m;
            index = Some(i);
        }
        if tied {
            Err(DecodeError::Ambiguous)
        } else {
            Ok(index)
        }
    }
}

/// Identity of a root, nested element or active enum variant.
pub trait XmlElement {
    /// Expanded name to emit.
    fn element_name(&self) -> Name<'_>;
    /// Rank this candidate without consuming input.
    fn match_name(name: Name<'_>) -> Match;
}

/// Error producing a typed XML value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// No element scope is available for a namespace-dependent scalar.
    MissingNamespaceContext,

    /// The requested name cannot be represented in the output scope.
    NamespaceConflict,

    /// Writer rejected the requested operation.
    Xml(Error),

    /// An annotated model rejected its current protocol values.
    Validation(&'static str),

    /// A scalar cannot be represented.
    InvalidValue,

    /// Exact documents cannot be embedded in another element.
    ExactEmbedding,

    /// Original document bytes were not retained.
    Unavailable,

    /// Destination is too small for this document.
    InsufficientCapacity,

    /// A retained owner cannot be matched to the encoded model.
    UnmatchedOwner,
}

/// Error decoding a typed XML value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecodeError {
    /// Input could not be parsed.
    Xml(Error),

    /// Scalar conversion failed.
    Value(ValueError),

    /// Unexpected name or unconsumed content.
    Unexpected,

    /// A complete message remains at end of stream.
    Undrained,

    /// A singleton field appeared more than once.
    Duplicate,

    /// Required attribute or element absent.
    Missing,

    /// More than one candidate at the highest rank.
    Ambiguous,

    /// Retention requires `capture_exact`.
    PolicyConflict,

    /// Configured limits cannot admit a root.
    InvalidLimits,

    /// An unrecognized attribute or child at the given UTF-8 byte offset.
    Unknown {
        /// True for an attribute, false for a child.
        attribute: bool,

        /// First byte of the assignment or opening delimiter.
        offset: usize,

        /// Byte length of the original qualified name.
        length: usize,
    },
}

impl DecodeError {
    /// Recover the offending qualified name from the same input document.
    #[must_use]
    pub fn unknown_name(self, input: &[u8]) -> Option<&str> {
        let Self::Unknown {
            attribute,
            offset,
            length,
        } = self
        else {
            return None;
        };
        let start = offset.checked_add(usize::from(!attribute))?;
        core::str::from_utf8(input.get(start..start.checked_add(length)?)?).ok()
    }
}

impl From<ValueError> for DecodeError {
    fn from(e: ValueError) -> Self {
        Self::Value(e)
    }
}
macro_rules! xml_error {
    ($ty:ty $(, $variant:ident, $message:literal)?) => {
        impl From<Error> for $ty {
            fn from(e: Error) -> Self {
                Self::Xml(e)
            }
        }
        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self {
                    Self::Xml(e) => e.fmt(f),
                    $(Self::$variant => f.write_str($message),)?
                    _ => write!(f, "XML {}: {self:?}", stringify!($ty)),
                }
            }
        }
        impl core::error::Error for $ty {}
    };
}
xml_error!(
    DecodeError,
    PolicyConflict,
    "XML policy requires metadata, use capture_exact"
);
xml_error!(EncodeError);
