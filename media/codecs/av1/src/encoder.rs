//! Encode single-layer AV1 pictures as low-overhead OBUs.

mod header;

use alloc::collections::TryReserveError;
use alloc::vec::Vec;
use core::{error, fmt};

use media_picture::{Format, Layout, Picture};

use crate::{FrameKind, tile};

/// Why a picture cannot be encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// The input must be planar 8-bit 4:2:0 with positive dimensions.
    Format,

    /// The matrix, color codes or chroma positions cannot be signalled.
    Color,

    /// The coded picture exceeds the encoder's dimension or area limit.
    Size,

    /// The input has a different format from the sequence.
    Changed,

    /// A buffer could not grow.
    Memory,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Format => "expected 8-bit YUV 4:2:0 with positive dimensions",
            Self::Color => "the color description cannot be stored in this AV1 stream",
            Self::Size => "the picture is too large for AV1 encoding",
            Self::Changed => "the picture format changed during AV1 encoding",
            Self::Memory => "could not reserve memory for AV1 encoding",
        })
    }
}

impl error::Error for EncodeError {}

impl From<TryReserveError> for EncodeError {
    fn from(_: TryReserveError) -> Self {
        Self::Memory
    }
}

/// Encodes one progressive picture per sample. The container supplies the timestamps.
///
/// ```
/// use media_av1::{Encoder, FrameKind, Setup};
/// use media_picture::{Edges, Format, Frame, Layout, Picture};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let format = Format::new(321, 181, Layout::Yuv420, 8);
/// let mut encoder = Encoder::lossless(format)?;
/// let setup = Setup::new(encoder.setup())?;
/// assert_eq!(setup.profile, 0);
/// let picture = Picture::from(Frame::<u8>::new(format, Edges::default(), 100_000)?);
/// let mut sample = Vec::new();
/// assert_eq!(encoder.encode(&picture, &mut sample)?, FrameKind::Key);
/// # Ok(())
/// # }
/// ```
pub struct Encoder {
    /// All pictures must have the same visible shape and color description.
    format: Format,

    /// Container configuration record including the sequence header.
    setup: Vec<u8>,

    /// One or two compressed tiles, reused between pictures.
    tiles: [Vec<u8>; 2],
}

/// Tile width in 8×8 blocks. Under section 6.8.14 the width and
/// area in superblocks must both be strictly below the maxima. At
/// equality two uniform columns suffice for every accepted frame.
fn tile_width(format: Format) -> usize {
    let columns = format.width.div_ceil(64);
    let rows = format.height.div_ceil(64);
    if columns == 64 || columns * rows == 64 * 36 {
        columns.div_ceil(2) as usize * 8
    } else {
        format.width.div_ceil(8) as usize
    }
}

impl Encoder {
    /// Start a lossless AV1 Main profile stream. Each sample is independently
    /// decodable. The visible dimensions may be odd. Unspecified range becomes
    /// limited, and unspecified chroma siting remains unspecified.
    /// With unspecified siting, signal the source transfer function
    /// outside the AV1 bitstream (section 6.4.2).
    /// Signals maximum parameters (level index 31), so check that the
    /// intended decoder accepts the picture size and data rate.
    ///
    /// # Errors
    /// Requires 8-bit YUV 4:2:0, dimensions in 1 to 4096 and at most 4096×2304
    /// samples after rounding both dimensions up to multiples of 64. Returns
    /// an error for unsupported color descriptions or allocation failure.
    pub fn lossless(format: Format) -> Result<Self, EncodeError> {
        if format.layout != Layout::Yuv420
            || format.luma_bits != 8
            || format.chroma_bits != 8
            || format.width == 0
            || format.height == 0
        {
            return Err(EncodeError::Format);
        }
        if format.width > 4096
            || format.height > 4096
            || format.width.div_ceil(64) * format.height.div_ceil(64) > 64 * 36
        {
            return Err(EncodeError::Size);
        }
        Ok(Self {
            format,
            setup: header::setup(format)?,
            tiles: [Vec::new(), Vec::new()],
        })
    }

    /// AV1 configuration for an MP4 `av1C` box or Matroska `CodecPrivate`.
    #[must_use]
    pub fn setup(&self) -> &[u8] {
        &self.setup
    }

    /// Replace `sample` with the low-overhead sequence and frame OBUs,
    /// without a temporal delimiter. Only the visible samples of a
    /// [`Picture::Eight`] are read. A 16-bit buffer is rejected even when
    /// its format declares just eight significant bits.
    ///
    /// # Errors
    /// A format change or an allocation failure leaves `sample` untouched.
    pub fn encode(
        &mut self,
        picture: &Picture,
        sample: &mut Vec<u8>,
    ) -> Result<FrameKind, EncodeError> {
        let Picture::Eight(frame) = picture else {
            return Err(EncodeError::Format);
        };
        if frame.format() != &self.format {
            return Err(EncodeError::Changed);
        }
        let columns = self.format.width.div_ceil(8) as usize;
        let step = tile_width(self.format);
        for (start, bytes) in (0..columns).step_by(step).zip(&mut self.tiles) {
            tile::encode::lossless(frame, start..(start + step).min(columns), bytes)?;
        }
        header::frame(self.format, &self.setup, &self.tiles, sample)?;
        Ok(FrameKind::Key)
    }
}

#[cfg(test)]
#[test]
fn a_full_area_also_splits_even_when_the_width_is_below_the_limit() {
    let width = |w, h| tile_width(Format::new(w, h, Layout::Yuv420, 8));
    assert_eq!(width(3072, 3008), 384);
    assert_eq!(width(3072, 3009), 192);
    assert_eq!(width(2304, 4096), 144);
    assert_eq!(width(4096, 2304), 256);
}
