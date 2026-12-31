//! Encode single-layer AV1 pictures as low-overhead OBUs.

mod header;

use alloc::collections::TryReserveError;
use alloc::vec::Vec;
use core::{error, fmt};

use media_picture::{Edges, Format, Frame, Layout, Picture};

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
/// Pictures are independent unless [`Self::key_interval`] enables prediction from the last picture.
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

    /// AV1 base quantizer index. Zero selects the reversible transform.
    quantizer: u8,

    /// Only quantized pictures need an independent copy of the prediction edges.
    reconstructed: Option<Frame<u8>>,

    /// Distance in pictures between random access points.
    interval: u32,

    /// Offset of the next picture in the group. Zero starts a new group.
    number: u32,

    /// Last picture as seen by the decoder, when predicting between pictures.
    reference: Option<Frame<u8>>,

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
    /// Start a lossless AV1 Main profile stream. By default each sample is
    /// independently decodable. Dimensions may be odd. Unspecified range becomes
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
        Self::new(format, 0)
    }

    /// Encode AV1 Main pictures with a fixed quantizer index. Each picture
    /// is a keyframe unless [`Self::key_interval`] enables prediction.
    ///
    /// Zero is [lossless](Self::lossless). Indices 1 through 255 discard
    /// detail, with larger values usually producing smaller samples. The
    /// container supplies the timestamps. The encoder reuses one rounded-up
    /// picture for prediction when the index is nonzero.
    ///
    /// # Errors
    /// The format, size and color limits are those of [`Self::lossless`].
    /// Returns [`EncodeError::Memory`] if a buffer cannot be allocated.
    pub fn new(format: Format, quantizer: u8) -> Result<Self, EncodeError> {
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
        let setup = header::setup(format)?;
        let reconstructed = if quantizer == 0 {
            None
        } else {
            Some(buffer(format)?)
        };
        Ok(Self {
            format,
            setup,
            quantizer,
            reconstructed,
            interval: 1,
            number: 0,
            reference: None,
            tiles: [Vec::new(), Vec::new()],
        })
    }

    /// Start a new group every `pictures` pictures, beginning with the
    /// next successful encode. Zero and one give independent keyframes.
    /// Higher values enable prediction from the previous picture and
    /// require storage for one additional frame. The encoder searches up
    /// to 16 whole luma samples in each direction and interpolates chroma
    /// at half-sample positions for odd displacements.
    #[must_use]
    pub fn key_interval(mut self, pictures: u32) -> Self {
        self.interval = pictures.max(1);
        self.request_keyframe();
        if self.interval == 1 {
            self.reference = None;
        }
        self
    }

    /// Start a new group with the next successfully encoded picture.
    pub fn request_keyframe(&mut self) {
        self.number = 0;
    }

    /// AV1 configuration for an MP4 `av1C` box or Matroska `CodecPrivate`.
    #[must_use]
    pub fn setup(&self) -> &[u8] {
        &self.setup
    }

    /// Replace `sample` with a frame OBU, preceded by the sequence header
    /// for [`FrameKind::Key`]. A [`FrameKind::Inter`] picture refers only to
    /// its predecessor. No sample contains a temporal delimiter.
    ///
    /// Only the visible samples of a
    /// [`Picture::Eight`] are read. A 16-bit buffer is rejected even when
    /// its format declares just eight significant bits.
    ///
    /// # Errors
    /// A format change or an allocation failure leaves `sample`, the last
    /// reference and the pending picture's position in the group unchanged.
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
        if self.interval > 1 && self.reference.is_none() {
            self.reference = Some(buffer(self.format)?);
        }
        let previous = if self.number == 0 {
            None
        } else {
            self.reference.as_ref()
        };
        let kind = if previous.is_some() {
            FrameKind::Inter
        } else {
            FrameKind::Key
        };
        let columns = self.format.width.div_ceil(8) as usize;
        let step = tile_width(self.format);
        for (start, bytes) in (0..columns).step_by(step).zip(&mut self.tiles) {
            tile::encode::picture(
                frame,
                self.quantizer,
                previous,
                self.reconstructed.as_mut(),
                start..(start + step).min(columns),
                bytes,
            )?;
        }
        header::frame(
            self.format,
            self.quantizer,
            kind,
            &self.setup,
            &self.tiles,
            sample,
        )?;

        // Only advance after the sample has been written. The decoder
        // extends the visible reference border when reading outside it.
        if let Some(reference) = &mut self.reference {
            if let Some(reconstructed) = &mut self.reconstructed {
                core::mem::swap(reference, reconstructed);
            } else {
                for p in 0..3 {
                    let mut output = reference.stored_mut(p);
                    for (to, from) in output.rows_mut().zip(frame.plane(p).rows()) {
                        to[..from.len()].copy_from_slice(from);
                    }
                }
            }
        }
        self.number += 1;
        if self.number == self.interval {
            self.number = 0;
        }
        Ok(kind)
    }
}

/// Room for a whole number of 8×8 blocks after the format checks above.
fn buffer(format: Format) -> Result<Frame<u8>, EncodeError> {
    let hidden = Edges {
        right: format.width.next_multiple_of(8) - format.width,
        bottom: format.height.next_multiple_of(8) - format.height,
        ..Edges::default()
    };
    Frame::new(format, hidden, u64::MAX).map_err(|_| EncodeError::Memory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Decoder, Header, Headers, Units};

    #[test]
    fn a_full_area_also_splits_even_when_the_width_is_below_the_limit() {
        let width = |w, h| tile_width(Format::new(w, h, Layout::Yuv420, 8));
        assert_eq!(width(3072, 3008), 384);
        assert_eq!(width(3072, 3009), 192);
        assert_eq!(width(2304, 4096), 144);
        assert_eq!(width(4096, 2304), 256);
    }

    fn source(width: u32, height: u32) -> Frame<u8> {
        let format = Format::new(width, height, Layout::Yuv420, 8);
        let edges = Edges {
            left: 4,
            top: 2,
            right: 1,
            bottom: 3,
        };
        let mut frame = Frame::<u8>::new(format, edges, 1 << 20).expect("source frame");
        let mut rng = 1_u32;
        for plane in 0..3 {
            for pixel in frame.stored_mut(plane).into_samples() {
                rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *pixel = rng.to_be_bytes()[0];
            }
        }
        frame
    }

    #[test]
    fn reconstructed_neighbors_match_the_decoder_at_each_cdf_boundary() {
        for (width, height) in [(1, 1), (7, 9), (16, 8), (65, 71), (73, 64), (4033, 9)] {
            let source = source(width, height);
            let format = *source.format();
            let input = Picture::from(source);
            let mut sample = Vec::new();
            for q in [1, 20, 21, 60, 61, 120, 121, 255] {
                let mut encoder = Encoder::new(format, q).expect("encoder");
                encoder.encode(&input, &mut sample).expect("encode");
                let expected = encoder.reconstructed.as_ref().expect("prediction");
                let mut decoder = Decoder::new(64 << 20);
                let mut headers = Headers::new();
                let mut signalled = None;
                for unit in Units::new(&sample) {
                    let unit = unit.expect("unit");
                    if let Some(Header::New(frame)) = headers.read(&unit).expect("header") {
                        signalled = Some(frame.quantizer.base);
                        assert_eq!(frame.tiles.count(), if width > 4032 { 2 } else { 1 });
                    }
                    decoder.push(&unit, None).expect("decode");
                }
                assert_eq!(signalled, Some(q));
                let shown = decoder.next_picture().expect("shown");
                assert!(!shown.is_damaged);
                let Picture::Eight(pixels) = shown.picture else {
                    panic!("expected 8-bit frame");
                };
                for plane in 0..3 {
                    let rows = expected.plane(plane).rows().zip(pixels.plane(plane).rows());
                    for (y, (predicted, actual)) in rows.enumerate() {
                        assert_eq!(
                            predicted, actual,
                            "{width}×{height}, q={q}, plane {plane}, row {y}"
                        );
                    }
                }

                // A fresh keyframe never depends on the previous picture.
                let mut next = Vec::new();
                let blank = Frame::<u8>::new(format, Edges::default(), 1 << 20).expect("blank");
                encoder
                    .encode(&Picture::from(blank), &mut next)
                    .expect("blank frame");
                encoder.encode(&input, &mut next).expect("second frame");
                assert_eq!(sample, next);
            }
        }
    }

    #[test]
    fn inter_references_match_every_decoded_sample() {
        for (width, height) in [(1, 13), (13, 1), (65, 67), (97, 80), (4033, 9)] {
            let mut frame = source(width, height);
            let mut sample = Vec::new();
            for q in [0, 1, 85, 255] {
                let mut encoder = Encoder::new(*frame.format(), q)
                    .expect("encoder")
                    .key_interval(u32::MAX);
                let mut decoder = Decoder::new(64 << 20);
                for n in 0_u8..6 {
                    for p in 0..3 {
                        for row in frame.stored_mut(p).rows_mut().skip(3) {
                            for value in row.iter_mut().skip(5).step_by(3) {
                                *value = value.wrapping_add(n * 11);
                            }
                        }
                    }
                    let input = Picture::from(frame.clone());
                    encoder.encode(&input, &mut sample).expect("encode");
                    for unit in Units::new(&sample) {
                        decoder.push(&unit.expect("unit"), None).expect("decode");
                    }
                    let shown = decoder.next_picture().expect("picture");
                    assert!(!shown.is_damaged);
                    let Picture::Eight(pixels) = shown.picture else {
                        panic!("eight bits")
                    };
                    let reference = encoder.reference.as_ref().expect("reference");
                    for p in 0..3 {
                        assert!(
                            pixels.plane(p).rows().eq(reference.plane(p).rows()),
                            "{width}×{height}, q={q}, picture {n}, plane {p}"
                        );
                        if q == 0 {
                            assert!(pixels.plane(p).rows().eq(frame.plane(p).rows()));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn repeated_texture_settles_instead_of_alternating_corrections() {
        let frame = source(8, 8);
        let format = *frame.format();
        let input = Picture::from(frame);
        for index in [1, 5, 16, 40, 60, 90, 150, 210] {
            let mut encoder = Encoder::new(format, index)
                .expect("encoder")
                .key_interval(20);
            let mut sample = Vec::new();
            let mut decoder = Decoder::new(1 << 24);
            let mut previous = None;
            for n in 0..12 {
                encoder.encode(&input, &mut sample).expect("encode");
                for unit in Units::new(&sample) {
                    decoder.push(&unit.expect("unit"), None).expect("decode");
                }
                let shown = decoder.next_picture().expect("picture");
                assert!(!shown.is_damaged);
                let Picture::Eight(pixels) = shown.picture else {
                    unreachable!()
                };
                if let Some(last) = previous.replace(pixels.clone())
                    && n >= 8
                {
                    for plane in 0..3 {
                        assert!(
                            pixels.plane(plane).rows().eq(last.plane(plane).rows()),
                            "index {index}, picture {n}, plane {plane}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn finer_steps_keep_more_of_a_detailed_picture() {
        let input = Picture::from(source(104, 86));
        let Picture::Eight(frame) = &input else {
            unreachable!()
        };
        let encode = |q| {
            let mut encoder = Encoder::new(*frame.format(), q).expect("encoder");
            let mut sample = Vec::new();
            encoder.encode(&input, &mut sample).expect("encode");
            let decoded = encoder.reconstructed.expect("reconstruction");
            let mut error = 0_u64;
            for p in 0..3 {
                for (actual, wanted) in decoded
                    .plane(p)
                    .rows()
                    .flatten()
                    .zip(frame.plane(p).rows().flatten())
                {
                    error += u64::from(actual.abs_diff(*wanted)).pow(2);
                }
            }
            (sample.len(), error)
        };
        let (fine, small) = encode(1);
        let (middle, moderate) = encode(100);
        let (coarse, large) = encode(230);
        assert!(fine > middle && middle > coarse);
        assert!(small < moderate && moderate < large);
        assert!(small < 104 * 86);
    }
}
