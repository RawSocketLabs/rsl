//! Makes PNG files.

mod error;

use alloc::vec::Vec;

use compression::{Compressor, Flush, zlib};
use media_picture::{Color, Format, Frame, Layout, Picture, Range, Sample};

use crate::chunk::{Chunk, SIGNATURE};
use crate::filter::Rows;

pub use error::EncodeError;

/// The largest width and height: section 7.1.
const MOST: u32 = i32::MAX.cast_unsigned();

/// How much of a row is compressed at once, and how long a chunk with a part of the image gets before the next one
/// starts.
const PART: usize = 1 << 16;

/// Makes PNG files.
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub struct Encoder;

/// What the first chunk says of an image: section 11.2.1.
#[derive(Clone, Copy, Debug)]
struct Header {
    /// How many pixels are in a row.
    width: u32,

    /// How many rows there are.
    height: u32,

    /// How many bytes a sample has.
    size: u8,

    /// Whether there are three samples of color in a pixel, or one.
    is_rgb: bool,

    /// Whether another one follows that says how opaque it is.
    has_alpha: bool,
}

impl Encoder {
    /// An encoder. So far there is nothing to choose.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// A whole file with what is shown of a picture.
    ///
    /// Next to the file, this needs memory for four rows, and aborts as a `Vec` does if there is too little.
    ///
    /// # Errors
    ///
    /// If a PNG image can't have the picture's layout, number of bits or size.
    pub fn encode(&self, picture: &Picture) -> Result<Vec<u8>, EncodeError> {
        let header = Header::new(picture.format())?;
        Ok(Self::file(header, picture, None))
    }

    /// The same with how opaque each pixel is, as a [gray](Layout::Gray) picture of the same size and number of bits: 0
    /// where nothing is to be seen.
    ///
    /// The colors are written as they are, also where nothing is to be seen. They have to be the full ones, and not those
    /// that were already made darker the less of them is to be seen (premultiplied).
    ///
    /// # Errors
    ///
    /// As for [`encode`](Self::encode), and if `alpha` is not such a picture.
    pub fn encode_with_alpha(
        &self,
        picture: &Picture,
        alpha: &Picture,
    ) -> Result<Vec<u8>, EncodeError> {
        let format = picture.format();
        let mut header = Header::new(format)?;
        header.has_alpha = true;
        let wanted = (Layout::Gray, format.width, format.height, format.luma_bits);
        let own = alpha.format();
        if (own.layout, own.width, own.height, own.luma_bits) != wanted {
            return Err(EncodeError::Alpha);
        }
        Ok(Self::file(header, picture, Some(alpha)))
    }

    /// All chunks of a file.
    fn file(header: Header, picture: &Picture, alpha: Option<&Picture>) -> Vec<u8> {
        let mut output = SIGNATURE.to_vec();
        Chunk::write(*b"IHDR", &header.bytes(), &mut output);
        write_color(picture.format().color, &mut output);
        match picture {
            Picture::Eight(frame) => header.write_image(frame, alpha, &mut output),
            Picture::Sixteen(frame) => header.write_image(frame, alpha, &mut output),
        }
        Chunk::write(*b"IEND", &[], &mut output);
        output
    }
}

impl Header {
    /// That of an image with this format, all of which is opaque.
    fn new(format: &Format) -> Result<Self, EncodeError> {
        let is_rgb = match format.layout {
            Layout::Gray => false,
            Layout::Rgb => true,
            other => return Err(EncodeError::Layout(other)),
        };
        let size = match format.luma_bits {
            8 => 1,
            16 => 2,
            other => return Err(EncodeError::Bits(other)),
        };
        let (width, height) = (format.width, format.height);
        let largest = width.max(height);
        if largest > MOST {
            return Err(EncodeError::TooLarge(largest));
        }
        Ok(Self {
            width,
            height,
            size,
            is_rgb,
            has_alpha: false,
        })
    }

    /// The data of the chunk.
    fn bytes(self) -> [u8; 13] {
        let mut bytes = [0; 13];
        bytes[..4].copy_from_slice(&self.width.to_be_bytes());
        bytes[4..8].copy_from_slice(&self.height.to_be_bytes());
        bytes[8] = 8 * self.size;
        bytes[9] = 2 * u8::from(self.is_rgb) + 4 * u8::from(self.has_alpha);
        // The rest stays 0: the only methods of compression and filtering there are, and no interlacing.
        bytes
    }

    /// Writes the chunks with the samples of a frame that has this format, and of `alpha`.
    fn write_image<S: Sample>(
        self,
        frame: &Frame<S>,
        alpha: Option<&Picture>,
        output: &mut Vec<u8>,
    ) {
        let colors = if self.is_rgb { 3 } else { 1 };
        let size = usize::from(self.size);
        let step = (colors + usize::from(self.has_alpha)) * size;
        let planes = [0, 1, 2].map(|index| frame.plane(index));
        let mut rows = Rows::new(planes[0].width(), step);
        let mut encoder = zlib::Encoder::new();
        let mut chunk = Chunk::start(*b"IDAT", output);
        for y in 0..planes[0].height() {
            let row = rows.next();
            for (index, plane) in planes[..colors].iter().enumerate() {
                put_samples(plane.row(y), self.size, step, &mut row[index * size..]);
            }
            let last = &mut row[colors * size..];
            match alpha {
                Some(Picture::Eight(alpha)) => {
                    put_samples(alpha.plane(0).row(y), self.size, step, last);
                }
                Some(Picture::Sixteen(alpha)) => {
                    put_samples(alpha.plane(0).row(y), self.size, step, last);
                }
                None => {}
            }
            for part in rows.filtered().chunks(PART) {
                let Ok(_) = encoder.compress(part, output, Flush::None);
                if chunk.len(output) >= PART {
                    chunk.end(output);
                    chunk = Chunk::start(*b"IDAT", output);
                }
            }
        }
        let Ok(_) = encoder.compress(&[], output, Flush::Finish);
        chunk.end(output);
    }
}

/// Puts samples of `size` bytes into a row, each `step` bytes after the one before it.
fn put_samples<S: Sample>(samples: &[S], size: u8, step: usize, row: &mut [u8]) {
    let samples = samples.iter().map(|&sample| -> u16 { sample.into() });
    if size == 1 {
        for (output, sample) in row.iter_mut().step_by(step).zip(samples) {
            // A frame of 8 bits has no larger ones, even if it is one of `u16`.
            *output = u8::try_from(sample).unwrap_or(u8::MAX);
        }
    } else {
        for (output, sample) in row.chunks_mut(step).zip(samples) {
            output[..2].copy_from_slice(&sample.to_be_bytes());
        }
    }
}

/// Writes the chunks that say what the colors mean, as far as that is known.
fn write_color(color: Color, output: &mut Vec<u8>) {
    let is_full = color.range != Range::Limited;
    // The others are "reserved" or "unspecified" in tables 2 and 3 of H.273.
    let is_known =
        matches!(color.primaries, 1 | 4..=12 | 22) && matches!(color.transfer, 1 | 4..=18);
    if (color.primaries, color.transfer, is_full)
        == (Color::SRGB.primaries, Color::SRGB.transfer, true)
    {
        // It is to be shown as a photograph is, and has this gamma for programs that only know that: section 11.3.2.5.
        Chunk::write(*b"sRGB", &[0], output);
        Chunk::write(*b"gAMA", &45_455_u32.to_be_bytes(), output);
    } else if is_known {
        let data = [color.primaries, color.transfer, 0, u8::from(is_full)];
        Chunk::write(*b"cICP", &data, output);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_side_is_longer_than_a_file_can_say() {
        let refusal = |width, height| {
            let format = Format::new(width, height, Layout::Gray, 8);
            Header::new(&format).err()
        };
        assert_eq!(refusal(MOST, MOST), None);
        for (width, height) in [(MOST + 1, 1), (1, MOST + 1)] {
            assert_eq!(
                refusal(width, height),
                Some(EncodeError::TooLarge(MOST + 1))
            );
        }
    }
}
