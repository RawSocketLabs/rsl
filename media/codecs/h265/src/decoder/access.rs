//! Leading pictures permitted by each kind of random access point
//! (7.4.2.2, 7.4.2.4.3 and 8.1.3).

use crate::Error;

/// State of the current coded video sequence.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Access {
    /// Stream start, after a sequence boundary or after a lost picture.
    #[default]
    Start,

    /// Leading pictures are forbidden or a trailing picture was decoded.
    Closed,

    /// Only decodable leading pictures may follow.
    Decodable,

    /// Both kinds may follow, but RASL pictures are suppressed.
    Suppress,

    /// A CRA within the current sequence permits both kinds for output.
    Open,
}

impl Access {
    /// A RASL at a broken link or initial CRA is never reconstructed.
    pub(super) fn suppresses(self, number: u8) -> bool {
        matches!(number, 8 | 9) && self == Self::Suppress
    }

    pub(super) fn after(self, number: u8) -> Result<Self, Error> {
        match number {
            16 => Ok(Self::Suppress),
            17 | 19 => Ok(Self::Decodable),
            18 | 20 => Ok(Self::Closed),
            21 if self == Self::Start => Ok(Self::Suppress),
            21 => Ok(Self::Open),
            6 | 7 if self == Self::Decodable => Ok(self),
            6..=9 if matches!(self, Self::Suppress | Self::Open) => Ok(self),
            6..=9 => Err(Error::Value("unexpected leading picture")),
            _ if self == Self::Start => Err(Error::Value("missing random access picture")),
            _ => Ok(Self::Closed),
        }
    }
}
