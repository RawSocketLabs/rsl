//! The settings for the blocks of a frame, from the compressed header (sections 6.3 and 7.3).

use crate::boolean::Boolean;
use crate::defaults::INITIAL;
use crate::{Error, Frame, Inter};

/// Frame-wide coding choices carried in the compressed header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Coding {
    /// How blocks choose a transform size.
    pub transforms: TransformMode,

    /// How inter blocks choose references. Absent from key and intra-only frames.
    pub references: Option<ReferenceMode>,
}

/// How to determine the size of the inverse transform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransformMode {
    /// Always 4 by 4, including for lossless coding.
    Only4,

    /// Largest that fits, up to 8 by 8.
    UpTo8,

    /// Largest that fits, up to 16 by 16.
    UpTo16,

    /// Largest that fits, up to 32 by 32.
    UpTo32,

    /// The size can be specified for each block.
    Select,
}

impl TransformMode {
    /// Largest possible side of a transform in samples.
    #[must_use]
    pub const fn maximum(self) -> u8 {
        4 << self.last()
    }

    /// Index of the largest allowed transform, starting at 4 by 4.
    pub(crate) const fn last(self) -> usize {
        match self {
            Self::Only4 => 0,
            Self::UpTo8 => 1,
            Self::UpTo16 => 2,
            Self::UpTo32 | Self::Select => 3,
        }
    }

    pub(crate) fn read(b: &mut Boolean<'_>, lossless: bool) -> Result<Self, Error> {
        if lossless {
            return Ok(Self::Only4);
        }
        Ok(match b.literal(2)? {
            0 => Self::Only4,
            1 => Self::UpTo8,
            2 => Self::UpTo16,
            _ if b.bit()? => Self::Select,
            _ => Self::UpTo32,
        })
    }
}

/// How many reference pictures each inter block predicts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferenceMode {
    /// One reference.
    Single,

    /// Two references on opposite sides in the indicated prediction order.
    Compound,

    /// Each block chooses between single and compound prediction.
    Select,
}

impl ReferenceMode {
    pub(crate) fn read(b: &mut Boolean<'_>, inter: Inter) -> Result<Self, Error> {
        let [last, golden, alternate] = inter.references.map(|r| r.is_forward);
        if (last == golden && last == alternate) || !b.bit()? {
            Ok(Self::Single)
        } else if b.bit()? {
            Ok(Self::Select)
        } else {
            Ok(Self::Compound)
        }
    }
}

impl Frame<'_> {
    /// Reads the transform and prediction choices, checking all probability updates and
    /// the final padding. Each update uses fixed probabilities, so this needs no tile data
    /// or previously decoded pictures. It does not change the state of [`Headers`](crate::Headers).
    ///
    /// # Errors
    ///
    /// If the compressed header is truncated or malformed. [`Headers::read`](crate::Headers::read)
    /// has already recorded the uncompressed header by this point.
    pub fn coding(&self) -> Result<Coding, Error> {
        let mut probabilities = INITIAL;
        probabilities.read(self)
    }
}
