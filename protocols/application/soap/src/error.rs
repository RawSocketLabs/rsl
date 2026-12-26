//! Local failures, distinct from a received SOAP Fault.
use core::fmt;
use xml::{DecodeError, QName};

/// Why the receiver could not accept this reply.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// Malformed XML, a resource limit, or a failed XML model mapping.
    Xml(DecodeError),

    /// The root was an Envelope from a different SOAP version.
    VersionMismatch,

    /// Missing, misplaced or malformed envelope structure.
    InvalidEnvelope,

    /// Invalid header block identity, role or control attribute.
    InvalidHeader,

    /// No handler explicitly understood this targeted mandatory block.
    MustUnderstand(QName),

    /// A header check rejected the set of understood blocks.
    Header(&'static str),

    /// Expected one body entry, either a response or a fault.
    InvalidBody,

    /// No explicit response variant matched this expanded name.
    UnexpectedResponse(QName),

    /// The wire used a forbidden or unsupported SOAP encoding.
    UnsupportedEncoding,

    /// The SOAP Fault did not satisfy the required structure or value rules.
    InvalidFault(DecodeError),

    /// A service value check failed after decoding a successful reply.
    Response(&'static str),
}

impl From<DecodeError> for Error {
    fn from(value: DecodeError) -> Self {
        Self::Xml(value)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Xml(e) => write!(f, "SOAP XML decoding failed ({e})"),
            Self::VersionMismatch => f.write_str("expected a SOAP 1.2 envelope"),
            Self::InvalidEnvelope => f.write_str("invalid SOAP envelope"),
            Self::InvalidHeader => f.write_str("invalid SOAP header block"),
            Self::MustUnderstand(name) | Self::UnexpectedResponse(name) => {
                let message = if matches!(self, Self::MustUnderstand(_)) {
                    "unhandled mandatory SOAP header"
                } else {
                    "unexpected SOAP response"
                };
                let name = name.name();
                write!(f, "{message} {{{}}}{}", name.namespace, name.local)
            }
            Self::Header(reason) => write!(f, "SOAP header check failed ({reason})"),
            Self::InvalidBody => f.write_str("expected one SOAP body entry"),
            Self::UnsupportedEncoding => f.write_str("unsupported or misplaced SOAP encoding"),
            Self::InvalidFault(e) => write!(f, "invalid SOAP fault ({e})"),
            Self::Response(reason) => write!(f, "SOAP response check failed ({reason})"),
        }
    }
}

impl core::error::Error for Error {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Xml(e) | Self::InvalidFault(e) => Some(e),
            _ => None,
        }
    }
}
