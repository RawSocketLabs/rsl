//! How large a frame is.

use core::ops::Shr;

use crate::bits::Bits;
use crate::frame::Reference;
use crate::headers::Slots;
use crate::{Error, Sequence};

/// The sizes of a frame, in samples of brightness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Size {
    /// The width of the picture (`UpscaledWidth`).
    pub width: u32,

    /// The height of the picture (`FrameHeight`).
    pub height: u32,

    /// The width with which it is coded (`FrameWidth`). If it is smaller, the picture is stretched while it is decoded.
    pub coded_width: u32,

    /// The width with which it should be shown (`RenderWidth`), as far as the encoder knows. Decoding ignores this.
    pub render_width: u32,

    /// The height with which it should be shown (`RenderHeight`), like the width.
    pub render_height: u32,

    /// How much smaller the coded width is, in eighths (`SuperresDenom`): 9 to 16, or 8 if it is the same.
    pub superres_denominator: u8,
}

impl Size {
    /// Reads the sizes, all of which are there if `is_different` (`frame_size_override_flag`).
    pub(crate) fn read(
        bits: &mut Bits<'_>,
        sequence: &Sequence,
        is_different: bool,
    ) -> Result<Self, Error> {
        let (mut width, mut height) = (sequence.width, sequence.height);
        if is_different {
            width = bits.take(sequence.width_bits.into())? + 1;
            height = bits.take(sequence.height_bits.into())? + 1;
            if width > sequence.width {
                return Err(Error::Value("frame_width_minus_1"));
            }
            if height > sequence.height {
                return Err(Error::Value("frame_height_minus_1"));
            }
        }
        let mut size = Self {
            width,
            height,
            coded_width: width,
            render_width: width,
            render_height: height,
            superres_denominator: 8,
        };
        size.read_superres(bits, sequence)?;
        if bits.flag()? {
            size.render_width = bits.take(16)? + 1;
            size.render_height = bits.take(16)? + 1;
        }
        Ok(size)
    }

    /// Reads the sizes of a frame that may have those of one of its references (`frame_size_with_refs`).
    pub(crate) fn read_with(
        bits: &mut Bits<'_>,
        sequence: &Sequence,
        references: &[Reference; 7],
        slots: &Slots,
    ) -> Result<Self, Error> {
        for reference in references {
            if bits.flag()? {
                let mut size = slots.frame(reference.slot)?.size;
                size.read_superres(bits, sequence)?;
                return Ok(size);
            }
        }
        Self::read(bits, sequence, true)
    }

    /// Reads how much smaller the coded width is than the width (`superres_params`).
    fn read_superres(&mut self, bits: &mut Bits<'_>, sequence: &Sequence) -> Result<(), Error> {
        self.superres_denominator = if sequence.has_superres && bits.flag()? {
            bits.byte(3)? + 9
        } else {
            8
        };
        let denominator = u32::from(self.superres_denominator);
        self.coded_width = (self.width * 8 + denominator / 2) / denominator;
        Ok(())
    }

    /// Whether blocks of this one can be predicted from a frame of such a size (section 6.8.6).
    pub(crate) const fn can_use(&self, other: &Self) -> bool {
        2 * self.coded_width >= other.width
            && 2 * self.height >= other.height
            && self.coded_width <= 16 * other.width
            && self.height <= 16 * other.height
    }

    /// How many columns of 4x4 samples are coded, always an even number (`MiCols`).
    #[must_use]
    pub fn columns(&self) -> u32 {
        (self.coded_width + 7).shr(3_u32) * 2
    }

    /// How many rows of 4x4 samples are coded, always an even number (`MiRows`).
    #[must_use]
    pub fn rows(&self) -> u32 {
        (self.height + 7).shr(3_u32) * 2
    }
}
