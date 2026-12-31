//! Encodes progressive pictures in Constrained Baseline.

mod headers;
mod macroblock;
mod motion;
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

use crate::decoder::motion::Motion;
use crate::decoder::transform::Scales;
use crate::{Kind, Scaling};
use headers::Headers;
use macroblock::{Counts, Edge, Quality, Slice};
use motion::Reference;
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

/// Makes a progressive Constrained Baseline stream with one picture per
/// sample. By default every picture is independently decodable. Use
/// [`key_interval`](Self::key_interval) to predict from the previous one.
/// Each sample starts with a four-byte NAL unit length.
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

    /// Most pictures per group, counting the initial IDR.
    interval: u32,

    /// Pictures already encoded in this group. Zero starts a fresh group.
    number: u32,

    /// Last successful reconstruction when inter prediction is enabled.
    reference: Option<Frame<u8>>,

    /// Motion of the previous row, reused across pictures.
    motion: Vec<Motion>,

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
        Self::start(format, rate, quantizer, true)
    }

    /// Encode pictures with durations supplied by the container.
    ///
    /// `peak_rate` is the reciprocal of the shortest interval between
    /// pictures, in frames per second as a numerator and denominator.
    /// For example, if the shortest frame lasts 16 ms, use `(1000, 16)`.
    /// This sets the level and byte budget. No timing is written in
    /// the sequence parameter set. The caller must store each timestamp
    /// and duration and respect the peak rate.
    ///
    /// Format, quantizer and key interval work as in [`Self::new`].
    ///
    /// # Errors
    ///
    /// If the format or peak rate exceeds the supported levels, either
    /// rate component is zero, the quantizer is outside 0..=51, or
    /// allocation fails.
    pub fn variable(
        format: Format,
        peak_rate: (u32, u32),
        quantizer: u8,
    ) -> Result<Self, EncodeError> {
        Self::start(format, peak_rate, quantizer, false)
    }

    fn start(
        format: Format,
        rate: (u32, u32),
        quantizer: u8,
        fixed: bool,
    ) -> Result<Self, EncodeError> {
        if quantizer > 51 {
            return Err(EncodeError::Quantizer);
        }
        let headers = Headers::new(format, rate, fixed)?;
        let frame = headers.frame(format)?;
        let mut above = Vec::new();
        above.try_reserve_exact(headers.across as usize)?;
        above.resize(headers.across as usize, [None; 8]);
        Ok(Self {
            headers,
            frame,
            above,
            id: false,
            reference: None,
            motion: Vec::new(),
            interval: 1,
            number: 0,
            qp: quantizer,
            out: Output::default(),
        })
    }

    /// Start a new group at least every `pictures` pictures. With 0 or 1
    /// every picture is an IDR. Larger intervals allow P pictures to refer
    /// to their predecessor. A group is capped at 2³⁰ pictures so the
    /// picture order count fits in 32 signed bits (8.2.1).
    ///
    /// Setting this also makes the next successful picture an IDR.
    #[must_use]
    pub fn key_interval(mut self, pictures: u32) -> Self {
        self.interval = pictures.clamp(1, 1_073_741_824);
        self.request_keyframe();
        if self.interval == 1 {
            self.reference = None;
            self.motion = Vec::new();
        }
        self
    }

    /// Start a new group with the next successfully encoded picture.
    pub fn request_keyframe(&mut self) {
        self.number = 0;
    }

    /// The picture and sequence parameter sets for the track, as an
    /// `avcC` payload or Matroska `CodecPrivate`. Available before encoding.
    #[must_use]
    pub fn setup(&self) -> &[u8] {
        &self.headers.setup
    }

    /// Replace `sample` with one encoded picture and return its slice kind.
    /// Only the visible samples of the input are read. Output is immediate.
    /// [`Kind::IdrSlice`] starts a group. [`Kind::Slice`] is a P picture
    /// with the preceding picture as its sole reference.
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
        if self.interval > 1 && self.reference.is_none() {
            let across = self.headers.across as usize;
            self.motion.try_reserve_exact(across)?;
            self.reference = Some(self.headers.frame(*input.format())?);
            self.motion.resize(across, Motion::NONE);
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
        let idr = self.number == 0;
        self.out.sample(if idr { 0x65 } else { 0x41 }, sample)?;

        // Only a successful encode can replace the reference or advance
        // frame_num. A retry may have overwritten all of the scratch frame.
        if let Some(reference) = &mut self.reference {
            core::mem::swap(&mut self.frame, reference);
        }
        if idr {
            self.id = !self.id;
        }
        self.number = (self.number + 1) % self.interval;
        Ok(if idr { Kind::IdrSlice } else { Kind::Slice })
    }

    fn picture(
        &mut self,
        input: &Frame<u8>,
        scales: &Scales,
        quality: Quality,
    ) -> Result<(), EncodeError> {
        self.out.clear();
        self.out.reserve(64)?;
        self.out.slice(self.id, self.number, quality.qp);
        let reference = if self.number == 0 {
            None
        } else {
            Some(Reference {
                frame: self.reference.as_ref().ok_or(EncodeError::Memory)?,
                row: &mut self.motion,
                corner: Motion::NONE,
            })
        };
        self.above.fill([None; 8]);
        let mut slice = Slice {
            frame: &mut self.frame,
            out: &mut self.out,
            scales,
            quality,
            prior: quality.qp,
            reference,
            skipped: 0,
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
        if slice.skipped != 0 {
            slice.out.ue(slice.skipped);
        }
        self.out.finish();
        Ok(())
    }
}

impl Headers {
    fn frame(&self, format: Format) -> Result<Frame<u8>, EncodeError> {
        let hidden = Edges {
            right: self.across * 16 - format.width,
            bottom: self.down * 16 - format.height,
            ..Edges::default()
        };
        Frame::new(format, hidden, u64::MAX).map_err(|_| EncodeError::Memory)
    }
}

impl Quality {
    /// Last AC threshold to try at QP 51.
    const LAST: i32 = 32;

    /// Quantization steps double every six points. At the last scale,
    /// successively omit the smallest AC levels. Keep all block means.
    fn reduce(&mut self, bytes: usize, budget: usize) -> Result<(), EncodeError> {
        let doublings = (bytes / budget).ilog2().to_le_bytes()[0];
        self.coarsen(3 + 6 * doublings)
    }

    fn coarsen(&mut self, increment: u8) -> Result<(), EncodeError> {
        if self.qp < 51 {
            self.qp = self.qp.saturating_add(increment).min(51);
        } else if self.minimum < Self::LAST {
            self.minimum *= 2;
        } else {
            return Err(EncodeError::Level);
        }
        Ok(())
    }
}
