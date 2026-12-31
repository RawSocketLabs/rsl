//! Encodes progressive pictures in Constrained Baseline.

mod headers;
mod macroblock;
mod output;
mod prediction;
mod residual;
mod transform;

#[cfg(test)]
mod tests;

use alloc::collections::TryReserveError;
use alloc::vec::Vec;
use core::{error, fmt};

use media_picture::{Edges, Format, Frame, Picture};

use crate::decoder::transform::Scales;
use crate::{Kind, Scaling};
use headers::Headers;
use macroblock::{Counts, Edge, Quality, Slice};
use output::Output;
use prediction::Place;

/// Why a picture or a stream could not be encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// The input must be planar 8-bit 4:2:0 with positive even dimensions.
    Format,

    /// The colors are reserved or cannot be signalled for these samples.
    Color,

    /// The frame rate is zero or does not fit the timing information.
    Rate,

    /// The luma quantizer is outside 0 to 51.
    Quantizer,

    /// The picture, the frame rate, or the encoded data exceeds the limits of the level.
    Level,

    /// The picture differs from the format of the stream.
    Changed,

    /// Memory could not be reserved for the picture or the sample.
    Memory,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Format => "expected 8-bit YUV 4:2:0 with positive even dimensions",
            Self::Color => "the color description cannot be stored in this H.264 stream",
            Self::Rate => "a positive frame rate must fit H.264 timing fields",
            Self::Quantizer => "the H.264 quantizer must be between 0 and 51",
            Self::Level => "the picture exceeds the H.264 level limits",
            Self::Changed => "the picture format changed during H.264 encoding",
            Self::Memory => "could not reserve memory for H.264 encoding",
        })
    }
}

impl error::Error for EncodeError {}

impl From<TryReserveError> for EncodeError {
    fn from(_: TryReserveError) -> Self {
        Self::Memory
    }
}

/// Makes a progressive Constrained Baseline stream with one independently
/// decodable picture per sample. Each sample starts with a four-byte NAL unit length.
///
/// ```
/// use media_h264::{Encoder, Kind, Setup, Units};
/// use media_picture::{Edges, Format, Frame, Layout, Picture};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let format = Format::new(320, 180, Layout::Yuv420, 8);
/// let mut encoder = Encoder::new(format, (30_000, 1_001), 26)?;
/// let size_len = Setup::new(encoder.setup())?.size_len;
/// let picture = Picture::from(Frame::<u8>::new(format, Edges::default(), 100_000)?);
/// let mut sample = Vec::new();
/// assert_eq!(encoder.encode(&picture, &mut sample)?, Kind::IdrSlice);
/// assert_eq!(Units::sized(&sample, size_len).count(), 1);
/// # Ok(())
/// # }
/// ```
pub struct Encoder {
    headers: Headers,

    /// The reconstructed samples, including the part hidden by the SPS.
    frame: Frame<u8>,

    /// The nonzero counts across the previous row of macroblocks.
    above: Vec<Edge>,

    /// The next `idr_pic_id`.
    id: bool,

    /// Requested luma quantizer.
    qp: u8,

    /// Raw slice payload, reused across pictures.
    out: Output,
}

impl Encoder {
    /// Start a track of 8-bit YUV 4:2:0 pictures. The frame rate is a
    /// numerator and denominator. For example, `(25, 1)` gives 25 frames
    /// per second. Unspecified range and siting take H.264's defaults
    /// of limited range and left-sited chroma.
    ///
    /// A smaller quantizer keeps more detail and usually takes more bytes.
    /// The encoder can increase it and discard small AC levels to meet the
    /// limits of the level. Even zero is lossy.
    ///
    /// # Errors
    ///
    /// If the dimensions are zero or odd, the format or rate cannot be
    /// represented, the quantizer is outside 0..=51, or allocation fails.
    pub fn new(format: Format, rate: (u32, u32), quantizer: u8) -> Result<Self, EncodeError> {
        if quantizer > 51 {
            return Err(EncodeError::Quantizer);
        }
        let headers = Headers::new(format, rate)?;
        let hidden = Edges {
            right: headers.across * 16 - format.width,
            bottom: headers.down * 16 - format.height,
            ..Edges::default()
        };
        let frame = Frame::new(format, hidden, u64::MAX).map_err(|_| EncodeError::Memory)?;
        let mut above = Vec::new();
        above.try_reserve_exact(headers.across as usize)?;
        above.resize(headers.across as usize, [None; 8]);
        Ok(Self {
            headers,
            frame,
            above,
            id: false,
            qp: quantizer,
            out: Output::default(),
        })
    }

    /// The picture and sequence parameter sets for the track, as an
    /// `avcC` payload or Matroska `CodecPrivate`. Available before encoding.
    #[must_use]
    pub fn setup(&self) -> &[u8] {
        &self.headers.setup
    }

    /// Replace `sample` with one encoded picture and return its slice kind.
    /// Only the visible samples of the input are read. Output is immediate.
    ///
    /// # Errors
    ///
    /// If the input is not a [`Picture::Eight`] of the declared format,
    /// memory runs out or the coded picture cannot fit the level.
    /// An error leaves `sample` and the next picture's identity unchanged.
    pub fn encode(&mut self, picture: &Picture, sample: &mut Vec<u8>) -> Result<Kind, EncodeError> {
        let Picture::Eight(input) = picture else {
            return Err(EncodeError::Format);
        };
        if input.format() != self.frame.format() {
            return Err(EncodeError::Changed);
        }
        let scales = Scales::new(&Scaling::FLAT);
        let mut quality = Quality {
            qp: self.qp,
            minimum: 1,
        };
        loop {
            self.picture(input, &scales, quality)?;
            if self.out.most() <= self.headers.bytes {
                break;
            }
            let bytes = self.out.size();
            if bytes <= self.headers.bytes {
                break;
            }
            quality.reduce(bytes, self.headers.bytes)?;
        }
        self.out.sample(0x65, sample)?;
        self.id = !self.id;
        Ok(Kind::IdrSlice)
    }

    fn picture(
        &mut self,
        input: &Frame<u8>,
        scales: &Scales,
        quality: Quality,
    ) -> Result<(), EncodeError> {
        self.out.clear();
        self.out.reserve(64)?;
        self.out.slice(self.id, quality.qp);
        self.above.fill([None; 8]);
        let mut slice = Slice {
            frame: &mut self.frame,
            out: &mut self.out,
            scales,
            quality,
            prior: quality.qp,
        };
        for y in 0..self.headers.down as usize {
            let mut left = [None; 8];
            for (x, above) in self.above.iter_mut().enumerate() {
                let mut counts = Counts {
                    left,
                    above: *above,
                };
                slice.encode(input, Place { x, y }, &mut counts)?;
                left = counts.left;
                *above = counts.above;
            }
        }
        self.out.finish();
        Ok(())
    }
}

impl Quality {
    /// Quantization steps double every six points. At the last scale,
    /// successively omit the smallest AC levels. Keep all block means.
    fn reduce(&mut self, bytes: usize, budget: usize) -> Result<(), EncodeError> {
        let doublings = (bytes / budget).ilog2().to_le_bytes()[0];
        self.coarsen(3 + 6 * doublings)
    }

    fn coarsen(&mut self, increment: u8) -> Result<(), EncodeError> {
        if self.qp < 51 {
            self.qp = self.qp.saturating_add(increment).min(51);
        } else if self.minimum < 32 {
            self.minimum *= 2;
        } else {
            return Err(EncodeError::Level);
        }
        Ok(())
    }
}
