//! How coarsely a frame is quantized.

use crate::bits::Bits;
use crate::frame::Segment;
use crate::{Error, Sequence};

/// The steps in which the values of a frame are counted (`quantization_params`): the higher the index, the coarser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Quantizer {
    /// The index of brightness (`base_q_idx`).
    pub base: u8,

    /// What is added for the mean of a block (`DeltaQYDc`).
    pub luma_dc: i8,

    /// What is added for the mean of a block in the first color plane (`DeltaQUDc`).
    pub u_dc: i8,

    /// What is added for the rest of a block in the first color plane (`DeltaQUAc`).
    pub u_ac: i8,

    /// What is added for the mean of a block in the second color plane (`DeltaQVDc`).
    pub v_dc: i8,

    /// What is added for the rest of a block in the second color plane (`DeltaQVAc`).
    pub v_ac: i8,

    /// Which matrices make some values of a block coarser than others (`qm_y`, `qm_u` and `qm_v`), if there are any.
    pub matrices: Option<[u8; 3]>,
}

/// How blocks can change the strength of the loop filter (`delta_lf_params`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct FilterChange {
    /// By which power of 2 the changes are multiplied (`delta_lf_res`).
    pub shift: u8,

    /// Whether the edges of each direction and plane have changes of their own (`delta_lf_multi`).
    pub is_multi: bool,
}

impl Quantizer {
    pub(crate) fn read(bits: &mut Bits<'_>, sequence: &Sequence) -> Result<Self, Error> {
        let mut quantizer = Self {
            base: bits.byte(8)?,
            luma_dc: Self::read_change(bits)?,
            u_dc: 0,
            u_ac: 0,
            v_dc: 0,
            v_ac: 0,
            matrices: None,
        };
        if !sequence.is_gray() {
            let is_different = sequence.has_separate_chroma && bits.flag()?;
            quantizer.u_dc = Self::read_change(bits)?;
            quantizer.u_ac = Self::read_change(bits)?;
            (quantizer.v_dc, quantizer.v_ac) = (quantizer.u_dc, quantizer.u_ac);
            if is_different {
                quantizer.v_dc = Self::read_change(bits)?;
                quantizer.v_ac = Self::read_change(bits)?;
            }
        }
        if bits.flag()? {
            let (luma, u) = (bits.byte(4)?, bits.byte(4)?);
            let v = if sequence.has_separate_chroma {
                bits.byte(4)?
            } else {
                u
            };
            quantizer.matrices = Some([luma, u, v]);
        }
        Ok(quantizer)
    }

    /// Reads what is added to the index (`read_delta_q`).
    fn read_change(bits: &mut Bits<'_>) -> Result<i8, Error> {
        if bits.flag()? { bits.small() } else { Ok(0) }
    }

    /// The index in a segment (`get_qindex`).
    #[must_use]
    pub fn index(&self, segment: &Segment) -> u8 {
        let index = i16::from(self.base) + segment.quantizer.unwrap_or(0);
        u8::try_from(index.clamp(0, 255)).unwrap_or(u8::MAX)
    }

    /// Whether a segment loses nothing (`LosslessArray`).
    pub(crate) fn is_lossless(&self, segment: &Segment) -> bool {
        let changes = [self.luma_dc, self.u_dc, self.u_ac, self.v_dc, self.v_ac];
        self.index(segment) == 0 && changes == [0; 5]
    }
}

impl FilterChange {
    pub(crate) fn read(bits: &mut Bits<'_>) -> Result<Option<Self>, Error> {
        if !bits.flag()? {
            return Ok(None);
        }
        Ok(Some(Self {
            shift: bits.byte(2)?,
            is_multi: bits.flag()?,
        }))
    }
}
