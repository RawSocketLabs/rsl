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
    /// Writer rejected the requested operation.
    Xml(Error),

    /// A scalar cannot be represented.
    InvalidValue,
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

    /// Required attribute or element absent.
    Missing,

    /// More than one candidate at the highest rank.
    Ambiguous,
}

impl From<ValueError> for DecodeError {
    fn from(e: ValueError) -> Self {
        Self::Value(e)
    }
}
macro_rules! xml_error {
    ($ty:ty) => {
        impl From<Error> for $ty {
            fn from(e: Error) -> Self {
                Self::Xml(e)
            }
        }
        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self {
                    Self::Xml(e) => e.fmt(f),
                    _ => write!(f, "XML {}: {self:?}", stringify!($ty)),
                }
            }
        }
        impl core::error::Error for $ty {}
    };
}
xml_error!(DecodeError);
xml_error!(EncodeError);
