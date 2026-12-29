//! What a file says before the image starts.

use alloc::boxed::Box;

use media_picture::{Color, Format, Layout, Range};

use super::Error;
use super::chunk::Chunk;

/// What the first chunk says of an image: section 11.2.1.
#[derive(Clone, Copy, Debug)]
pub(super) struct Header {
    /// How many pixels are in a row. Never 0.
    width: u32,

    /// How many rows there are. Never 0.
    height: u32,

    /// How many bits a sample has, or the number of a color: 1, 2, 4, 8 or 16.
    pub(super) bits: u8,

    /// What a pixel is made of.
    pub(super) kind: Kind,

    /// Whether the pixels come in seven passes.
    is_interlaced: bool,
}

/// What a pixel is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Gray,

    Rgb,

    /// The number of a color in a table.
    Indexed,

    GrayAlpha,

    RgbAlpha,
}

/// A part of an image that has rows of its own: section 8.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pass {
    /// The column of its first pixel.
    pub(super) left: usize,

    /// The row of its first pixel.
    pub(super) top: usize,

    /// How many columns further the next pixel is.
    pub(super) across: usize,

    /// How many rows further the next row is.
    pub(super) down: usize,

    /// How many pixels are in each of its rows.
    pub(super) width: usize,

    /// How many rows it has. None if the image is too narrow for this pass.
    pub(super) height: usize,
}

/// What the chunks between the first one and the image say, as far as it matters here.
#[derive(Clone, Debug, Default)]
pub(super) struct Notes<'a> {
    /// The colors that pixels have the numbers of.
    colors: Option<&'a [[u8; 3]]>,

    /// What says which pixels are transparent.
    alphas: Option<&'a [u8]>,

    /// The numbers of H.273 for what the colors mean.
    code_points: Option<Color>,

    /// Whether the colors are those of sRGB.
    is_srgb: bool,

    /// The name of a color profile and its compressed bytes. It counts more than that.
    pub(super) profile: Option<&'a [u8]>,

    /// What a camera noted.
    pub(super) exif: Option<&'a [u8]>,

    /// Whether the image is a part of an animation, or stands for one.
    pub(super) is_animated: bool,

    /// Whether something had to be left out because it is damaged.
    pub(super) is_damaged: bool,
}

/// What the bytes of a row stand for.
#[derive(Clone, Debug)]
pub(super) enum Pixels {
    /// Samples of 1 or 2 bytes, as many as there are planes.
    Plain,

    /// Gray samples with fewer bits than a byte.
    Small {
        bits: u8,

        /// The sample of transparent pixels.
        key: Option<u8>,
    },

    /// Samples as in [`Pixels::Plain`], but for the alpha.
    Keyed {
        /// The bytes of transparent pixels.
        key: [u8; 6],
    },

    /// Numbers of colors.
    Indexed {
        bits: u8,

        /// The colors with their alphas. Those that the file doesn't have are black.
        colors: Box<[[u8; 4]; 256]>,

        /// How many the file has.
        count: usize,
    },
}

impl Header {
    /// Reads the first chunk of a file.
    pub(super) fn read(chunk: &Chunk<'_>) -> Result<Self, Error> {
        if chunk.kind != *b"IHDR" {
            let is_known = matches!(&chunk.kind, b"PLTE" | b"IDAT" | b"IEND");
            return Err(if chunk.is_critical() && !is_known {
                Error::UnknownChunk(chunk.kind)
            } else {
                Error::Missing("image header")
            });
        }
        let data = chunk.needed()?;
        let &[
            w0,
            w1,
            w2,
            w3,
            h0,
            h1,
            h2,
            h3,
            bits,
            kind,
            compression,
            filter,
            interlacing,
        ] = data
        else {
            return Err(Error::Value("image header"));
        };
        let [width, height] = [[w0, w1, w2, w3], [h0, h1, h2, h3]].map(u32::from_be_bytes);
        if [width, height]
            .iter()
            .any(|&size| size == 0 || size.cast_signed() < 0)
        {
            return Err(Error::Value("image size"));
        }
        let kind = match (kind, bits) {
            (0, 1 | 2 | 4 | 8 | 16) => Kind::Gray,
            (2, 8 | 16) => Kind::Rgb,
            (3, 1 | 2 | 4 | 8) => Kind::Indexed,
            (4, 8 | 16) => Kind::GrayAlpha,
            (6, 8 | 16) => Kind::RgbAlpha,
            _ => return Err(Error::Value("color type")),
        };
        if compression != 0 {
            return Err(Error::Value("compression method"));
        }
        if filter != 0 {
            return Err(Error::Value("filter method"));
        }
        if interlacing > 1 {
            return Err(Error::Value("interlace method"));
        }
        Ok(Self {
            width,
            height,
            bits,
            kind,
            is_interlaced: interlacing == 1,
        })
    }

    /// The format of a picture for it.
    pub(super) fn format(&self, color: Color) -> Format {
        let layout = match self.kind {
            Kind::Gray | Kind::GrayAlpha => Layout::Gray,
            Kind::Rgb | Kind::RgbAlpha | Kind::Indexed => Layout::Rgb,
        };
        let mut format = Format::new(self.width, self.height, layout, self.bits.max(8));
        format.color = color;
        format
    }

    /// The passes that its pixels come in. An image that is not interlaced is a single one.
    pub(super) fn passes(&self) -> impl Iterator<Item = Pass> + use<> {
        // Section 8.1.
        const PASSES: [[usize; 4]; 7] = [
            [0, 0, 8, 8],
            [4, 0, 8, 8],
            [0, 4, 4, 8],
            [2, 0, 4, 4],
            [0, 2, 2, 4],
            [1, 0, 2, 2],
            [0, 1, 1, 2],
        ];
        let passes = if self.is_interlaced {
            &PASSES[..]
        } else {
            &[[0, 0, 1, 1]]
        };
        // Both are less than 2^31.
        let (width, height) = (self.width as usize, self.height as usize);
        passes.iter().map(move |&[left, top, across, down]| Pass {
            left,
            top,
            across,
            down,
            width: width.saturating_sub(left).div_ceil(across),
            height: height.saturating_sub(top).div_ceil(down),
        })
    }

    /// How many bits a pixel has in the file.
    fn pixel_bits(&self) -> usize {
        let samples = match self.kind {
            Kind::Gray | Kind::Indexed => 1,
            Kind::GrayAlpha => 2,
            Kind::Rgb => 3,
            Kind::RgbAlpha => 4,
        };
        samples * usize::from(self.bits)
    }

    /// How many bytes come between two that are compared by filters: section 9.2.
    pub(super) fn step(&self) -> usize {
        self.pixel_bits().div_ceil(8)
    }

    /// How many bytes the longest row has, which no pass has a longer one than. There is none as with
    /// [`row_size`](Self::row_size).
    pub(super) fn largest_row(&self) -> Option<usize> {
        self.row_size(self.width as usize)
    }

    /// How many bytes so many pixels of a row have. There is none if that is more than a slice can have.
    pub(super) fn row_size(&self, width: usize) -> Option<usize> {
        Some(width.checked_mul(self.pixel_bits())?.div_ceil(8))
    }
}

impl<'a> Notes<'a> {
    /// Reads a chunk that comes before the image.
    pub(super) fn read(&mut self, header: &Header, chunk: &Chunk<'a>) -> Result<(), Error> {
        match &chunk.kind {
            // For other images, it is only a suggestion.
            b"PLTE" if header.kind == Kind::Indexed => {
                let (colors, rest) = chunk.needed()?.as_chunks::<3>();
                let is_right = rest.is_empty() && (1..=256).contains(&colors.len());
                if !is_right || self.colors.is_some() {
                    return Err(Error::Value("palette"));
                }
                self.colors = Some(colors);
            }
            b"PLTE" => {}
            b"IHDR" => return Err(Error::Value("second image header")),
            b"tRNS" if self.alphas.is_none() => self.alphas = self.optional(chunk, |_| true),
            b"cICP" if self.code_points.is_none() => {
                // PNG has no other matrix: section 11.3.2.6.
                let is_right = |data: &[u8]| matches!(data, [_, _, 0, 0 | 1]);
                if let Some(&[primaries, transfer, _, is_full]) = self.optional(chunk, is_right) {
                    let range = if is_full == 1 {
                        Range::Full
                    } else {
                        Range::Limited
                    };
                    self.code_points = Some(Color {
                        primaries,
                        transfer,
                        matrix: 0,
                        range,
                    });
                }
            }
            b"sRGB" => {
                // One of the four rendering intents: section 11.3.2.5.
                let is_right = |data: &[u8]| matches!(data, [0..=3]);
                self.is_srgb |= self.optional(chunk, is_right).is_some();
            }
            b"iCCP" => {
                let profile = self.optional(chunk, |_| true);
                self.profile = self.profile.or(profile);
            }
            // Decoding needs neither, so nothing is missing if they are damaged.
            b"eXIf" => self.exif = self.exif.or(chunk.needed().ok()),
            // How many frames there are, and how often they are shown. None is not valid: section 11.3.6.1.
            b"acTL" => {
                let is_right = |data: &[u8]| matches!(data, [frames @ .., _, _, _, _] if frames.len() == 4 && frames != [0; 4]);
                self.is_animated |= chunk.needed().is_ok_and(is_right);
            }
            _ if chunk.is_critical() => return Err(Error::UnknownChunk(chunk.kind)),
            _ => {}
        }
        Ok(())
    }

    /// The data of a chunk that the image can be decoded without, if it is right. Otherwise it is as if the chunk weren't
    /// there: section 13.2.
    fn optional(
        &mut self,
        chunk: &Chunk<'a>,
        is_right: impl Fn(&[u8]) -> bool,
    ) -> Option<&'a [u8]> {
        let is_right = is_right(chunk.data) && !chunk.is_wrong();
        self.is_damaged |= !is_right;
        is_right.then_some(chunk.data)
    }

    /// What the colors of the image mean. The most exact chunk counts: section 4.3.
    pub(super) fn color(&self) -> Color {
        let unknown = Color {
            primaries: Color::UNSPECIFIED,
            transfer: Color::UNSPECIFIED,
            matrix: 0,
            range: Range::Full,
        };
        let is_srgb = self.is_srgb && self.profile.is_none();
        let other = if is_srgb { Color::SRGB } else { unknown };
        self.code_points.unwrap_or(other)
    }

    /// What the rows of the image are made of, and whether some of it can be transparent.
    pub(super) fn pixels(&mut self, header: &Header) -> Result<(Pixels, bool), Error> {
        let bits = header.bits;
        if header.kind == Kind::Indexed {
            let own = self.colors.ok_or(Error::Missing("palette"))?;
            let mut colors = Box::new([[0, 0, 0, u8::MAX]; 256]);
            for (color, own) in colors.iter_mut().zip(own) {
                color[..3].copy_from_slice(own);
            }
            // There may be fewer, but not more.
            let alphas = self.transparent(|data| (1..=own.len()).contains(&data.len()));
            for (color, &alpha) in colors.iter_mut().zip(alphas.unwrap_or_default()) {
                color[3] = alpha;
            }
            let count = own.len();
            let pixels = Pixels::Indexed {
                bits,
                colors,
                count,
            };
            return Ok((pixels, alphas.is_some()));
        }
        // A sample always has two bytes there. What it has above its bits doesn't count: section 11.3.1.1.
        let mut key = [0; 6];
        let samples = match header.kind {
            Kind::Gray => 1,
            Kind::Rgb => 3,
            _ => return Ok((Pixels::Plain, true)),
        };
        let data = self.transparent(|data| data.len() == 2 * samples);
        let is_keyed = data.is_some();
        let own = data.unwrap_or_default().as_chunks::<2>().0;
        for (index, &[high, low]) in own.iter().enumerate() {
            if bits == 16 {
                key[2 * index..][..2].copy_from_slice(&[high, low]);
            } else {
                key[index] = low;
            }
        }
        let pixels = if bits < 8 {
            let [first, ..] = key;
            Pixels::Small {
                bits,
                key: is_keyed.then_some(first % (1 << bits)),
            }
        } else if is_keyed {
            Pixels::Keyed { key }
        } else {
            Pixels::Plain
        };
        Ok((pixels, is_keyed))
    }

    /// What says which pixels are transparent, if it is right for this kind of image.
    fn transparent(&mut self, is_right: impl Fn(&[u8]) -> bool) -> Option<&'a [u8]> {
        let right = self.alphas.filter(|data| is_right(data));
        self.is_damaged |= right.is_none() && self.alphas.is_some();
        right
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;

    use super::*;

    /// Each pixel of an image comes in exactly one pass, and in the order of the figure in section 8.1.
    #[test]
    fn passes_have_every_pixel_once() {
        const FIGURE: [[u8; 8]; 8] = [
            [1, 6, 4, 6, 2, 6, 4, 6],
            [7; 8],
            [5, 6, 5, 6, 5, 6, 5, 6],
            [7; 8],
            [3, 6, 4, 6, 3, 6, 4, 6],
            [7; 8],
            [5, 6, 5, 6, 5, 6, 5, 6],
            [7; 8],
        ];
        for (width, height) in
            (1..=17).flat_map(|width| (1..=17).map(move |height| (width, height)))
        {
            let header = Header {
                width,
                height,
                bits: 8,
                kind: Kind::Gray,
                is_interlaced: true,
            };
            let (width, height) = (width as usize, height as usize);
            let mut image = vec![0; width * height];
            for (number, pass) in (1_u8..).zip(header.passes()) {
                for (row, column) in (0..pass.height)
                    .flat_map(|row| (0..pass.width).map(move |column| (row, column)))
                {
                    let (x, y) = (pass.left + column * pass.across, pass.top + row * pass.down);
                    assert!(x < width && y < height);
                    image[y * width + x] += number;
                }
            }
            let expected: Vec<u8> = (0..width * height)
                .map(|at| FIGURE[at / width % 8][at % width % 8])
                .collect();
            assert_eq!(image, expected);
        }
    }
}
