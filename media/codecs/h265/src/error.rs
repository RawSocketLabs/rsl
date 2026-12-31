//! Why something could not be read.

use core::{error, fmt};

/// A failure while reading H.265.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The input ends inside a field or before the declared end of a unit.
    Short,

    /// Syntax data remains before the trailing bits of a parameter set.
    Extra,

    /// Size in bytes of a parameter set too large to read.
    Long(usize),

    /// The named quantity exceeds this implementation's limit.
    Limit(&'static str),

    /// A parameter set belongs to an unsupported enhancement layer.
    Layer(u8),

    /// The first nonzero byte does not finish a start code.
    NoStart,

    /// The decoder configuration uses an unknown version.
    Version(u8),

    /// A forbidden value of the named field.
    Value(&'static str),

    /// Storage for the unescaped payload could not be reserved.
    Allocation,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Short => f.write_str("incomplete H.265 data"),
            Self::Extra => f.write_str("extra data in an H.265 parameter set"),
            Self::Long(n) => write!(f, "H.265 parameter set too long ({n} bytes)"),
            Self::Limit(field) => write!(f, "H.265 {field} exceeds the supported limit"),
            Self::Layer(layer) => write!(f, "unsupported H.265 layer {layer}"),
            Self::NoStart => f.write_str("missing H.265 start code"),
            Self::Version(version) => write!(f, "unknown H.265 configuration version {version}"),
            Self::Value(field) => write!(f, "invalid H.265 {field}"),
            Self::Allocation => f.write_str("cannot allocate the H.265 payload"),
        }
    }
}

impl error::Error for Error {}
