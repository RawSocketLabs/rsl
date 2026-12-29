//! Makes JPEG files.

mod codes;
mod error;
mod planes;
mod tokens;

use alloc::vec::Vec;
use core::ops::{BitOr, Shl};

use media_picture::{Color, Format, Frame, Layout, Picture, Range, Sample};

use crate::tables::Steps;
use crate::transform::forward;
use planes::Strip;
use tokens::Tokens;

pub use error::EncodeError;

/// Makes JPEG files.
#[derive(Clone, Copy, Debug)]
pub struct Encoder {
    /// From 1 to 100.
    quality: u8,

    /// How fine colors are.
    chroma: Chroma,
}

/// How fine the colors of an image are. Its brightness always has a sample for every pixel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Chroma {
    /// Two by two pixels share a sample of color (4:2:0), as in most images. Thin lines in strong colors get paler.
    #[default]
    Half,

    /// Every pixel has its own (4:4:4).
    Full,
}

impl Encoder {
    /// An encoder for a quality from 1 to 100, with [`Chroma::Half`].
    ///
    /// The numbers mean what they do in most other programs. Files get larger faster and faster towards 100, and even
    /// there an image doesn't stay exactly the same.
    ///
    /// # Errors
    ///
    /// If there is no such quality.
    pub const fn new(quality: u8) -> Result<Self, EncodeError> {
        if quality < 1 || quality > 100 {
            return Err(EncodeError::Quality(quality));
        }
        Ok(Self {
            quality,
            chroma: Chroma::Half,
        })
    }

    /// Makes colors as fine as this.
    #[must_use]
    pub const fn chroma(mut self, chroma: Chroma) -> Self {
        self.chroma = chroma;
        self
    }

    /// A whole file with what is shown of a picture.
    ///
    /// Besides the file, this keeps 4 bytes for each number that isn't zero after rounding, and for a few things more per
    /// block, in a `Vec` that may have three times that while it grows. There are at most as many as samples: one for each
    /// pixel of a gray picture, and 1.5 with [`Chroma::Half`] or 3 with [`Chroma::Full`] of any other, with sides rounded
    /// up to multiples of 8, or of 16 with [`Chroma::Half`]. Usually most numbers are zero. It panics or aborts as a `Vec`
    /// does if there is too little memory.
    ///
    /// # Errors
    ///
    /// If a JPEG image can't have the picture's layout, number of bits, colors or size.
    pub fn encode(&self, picture: &Picture) -> Result<Vec<u8>, EncodeError> {
        let header = Header::new(picture.format(), self.chroma)?;
        let steps = Steps::new(self.quality);
        let tokens = match picture {
            Picture::Eight(frame) => header.tokens(frame, &steps),
            Picture::Sixteen(frame) => header.tokens(frame, &steps),
        };
        Ok(header.file(&steps, &tokens))
    }
}

/// What kinds of parts a file has (table B.1).
#[derive(Clone, Copy, Debug)]
#[repr(u8)]
enum Marker {
    /// The size of the image and its planes, for the baseline process.
    Frame = 0xC0,

    /// Codes.
    Codes = 0xC4,

    /// The first two bytes.
    Start = 0xD8,

    /// The last two bytes.
    End = 0xD9,

    /// The data.
    Scan = 0xDA,

    /// How large the steps are.
    Steps = 0xDB,

    /// That this is a JFIF file.
    Jfif = 0xE0,
}

impl Marker {
    /// Writes only the marker.
    fn write(self, output: &mut Vec<u8>) {
        output.extend([0xFF, self as u8]);
    }

    /// Writes the marker and what belongs to it.
    fn write_with(self, data: &[u8], output: &mut Vec<u8>) {
        self.write(output);
        // The longest are codes, with 17 bytes and one for each of at most 256 values.
        let length = u16::try_from(data.len() + 2).unwrap_or(u16::MAX);
        output.extend(length.to_be_bytes());
        output.extend(data);
    }
}

/// What a file says of an image.
#[derive(Clone, Copy, Debug)]
struct Header {
    /// How many pixels are in a row.
    width: u16,

    /// How many rows there are.
    height: u16,

    /// How many planes there are: 1 or 3.
    planes: u8,

    /// How many pixels share a sample of color, across and down: 1 or 2.
    step: u8,
}

impl Header {
    /// That of an image with this format.
    fn new(format: &Format, chroma: Chroma) -> Result<Self, EncodeError> {
        let (planes, step) = match (format.layout, chroma) {
            (Layout::Gray, _) => (1, 1),
            (Layout::Rgb, Chroma::Half) => (3, 2),
            (Layout::Rgb, Chroma::Full) => (3, 1),
            (other, _) => return Err(EncodeError::Layout(other)),
        };
        if format.luma_bits != 8 {
            return Err(EncodeError::Bits(format.luma_bits));
        }
        let color = format.color;
        let is_srgb = matches!(color.primaries, 1 | Color::UNSPECIFIED)
            && matches!(color.transfer, 13 | Color::UNSPECIFIED)
            && color.range != Range::Limited;
        if !is_srgb {
            return Err(EncodeError::Color(color));
        }
        let side = |size| u16::try_from(size).map_err(|_| EncodeError::TooLarge(size));
        Ok(Self {
            width: side(format.width)?,
            height: side(format.height)?,
            planes,
            step,
        })
    }

    /// Everything that is to be written of the samples of a frame that has this format.
    fn tokens<S: Sample>(self, frame: &Frame<S>, steps: &[Steps; 2]) -> Tokens {
        let [count, step] = [self.planes, self.step].map(usize::from);
        let planes = [0, 1, 2].map(|plane| frame.plane(plane));
        let planes = &planes[..count];
        let mut strip = Strip::new(self.width.into(), count, step);
        let mut tokens = Tokens::new();
        for top in (0..self.height.into()).step_by(8 * step) {
            strip.fill(planes, top);
            // The blocks for the same part of the image are together (section A.2.3).
            for left in (0..strip.width() / 8).step_by(step) {
                for y in 0..step {
                    for x in left..left + step {
                        let waves = forward(&strip.block(0, 8 * x, 8 * y));
                        tokens.add(0, &steps[0].count(&waves));
                    }
                }
                for plane in 1..count {
                    let waves = forward(&strip.block(plane, 8 * left / step, 0));
                    tokens.add(plane, &steps[1].count(&waves));
                }
            }
        }
        tokens
    }

    /// The whole file.
    fn file(self, steps: &[Steps; 2], tokens: &Tokens) -> Vec<u8> {
        // Brightness has its own steps and codes, and both planes of color share the others.
        let kinds = if self.planes == 1 { 1 } else { 2 };
        let mut output = Vec::new();
        Marker::Start.write(&mut output);
        // Version 1.02, square pixels of no known size, and no small image (ITU-T T.871, section 10.1).
        Marker::Jfif.write_with(b"JFIF\0\x01\x02\0\0\x01\0\x01\0\0", &mut output);
        for (number, steps) in (0..).zip(&steps[..kinds]) {
            let mut data = Vec::from([number]);
            data.extend(steps.bytes());
            Marker::Steps.write_with(&data, &mut output);
        }

        let [height, width] = [self.height, self.width].map(u16::to_be_bytes);
        let mut data = Vec::from([8, height[0], height[1], width[0], width[1], self.planes]);
        for number in 1..=self.planes {
            let (step, kind) = if number == 1 { (self.step, 0) } else { (1, 1) };
            data.extend([number, step.shl(4_u32).bitor(step), kind]);
        }
        Marker::Frame.write_with(&data, &mut output);

        let codes = tokens.codes();
        // The upper half says whether they are for the first number of each block, and the lower half for which planes.
        for (codes, place) in codes.iter().zip([0x00, 0x10, 0x01, 0x11]).take(2 * kinds) {
            let mut data = Vec::from([place]);
            codes.write(&mut data);
            Marker::Codes.write_with(&data, &mut output);
        }

        let mut data = Vec::from([self.planes]);
        for number in 1..=self.planes {
            data.extend([number, if number == 1 { 0x00 } else { 0x11 }]);
        }
        // All 64 numbers of each block, and all of their bits.
        data.extend([0, 63, 0]);
        Marker::Scan.write_with(&data, &mut output);
        tokens.write(&codes, &mut output);
        Marker::End.write(&mut output);
        output
    }
}
