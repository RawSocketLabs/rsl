//! Puts the pixels of an image into planes.

use alloc::vec::Vec;
use core::ops::{BitAnd, Shr};

use media_picture::{Color, Edges, Format, Frame, Layout, Range, Sample};

use super::Error;
use super::header::{Pass, Pixels};

/// How samples of a type are stored in a file.
pub(super) trait Depth: Sample {
    /// How many bytes each has.
    const BYTES: usize;

    /// What is shown where nothing could be decoded.
    const MIDDLE: Self;

    /// The largest one, which is an opaque alpha.
    const MOST: Self;

    /// The one that these bytes start with.
    fn read(bytes: &[u8]) -> Self;
}

impl Depth for u8 {
    const BYTES: usize = 1;

    const MIDDLE: Self = 0x80;

    const MOST: Self = Self::MAX;

    #[inline]
    fn read(bytes: &[u8]) -> Self {
        bytes[0]
    }
}

impl Depth for u16 {
    const BYTES: usize = 2;

    const MIDDLE: Self = 0x8080;

    const MOST: Self = Self::MAX;

    #[inline]
    fn read(bytes: &[u8]) -> Self {
        Self::from_be_bytes([bytes[0], bytes[1]])
    }
}

/// The pictures that an image is decoded into.
#[derive(Debug)]
pub(super) struct Canvas<S> {
    /// What the bytes of rows stand for.
    pixels: Pixels,

    /// The colors, or the brightness.
    pub(super) picture: Frame<S>,

    /// How opaque each pixel is, if the image says so.
    pub(super) alpha: Option<Frame<S>>,

    /// The samples of a row, if they have to be made of its bytes first. They have as many bytes as in other images.
    made: Vec<u8>,

    /// Whether some pixels have a color that the file doesn't have.
    pub(super) is_damaged: bool,
}

impl<S: Depth> Canvas<S> {
    /// One for an image of this format, which may take `most` bytes with or without an alpha.
    pub(super) fn new(
        format: Format,
        pixels: Pixels,
        has_alpha: bool,
        most: u64,
    ) -> Result<Self, Error> {
        let picture = Frame::new(format, Edges::default(), most)?;
        let mut opacity = Format::new(format.width, format.height, Layout::Gray, S::BITS);
        opacity.color = Color {
            range: Range::Full,
            ..Color::UNKNOWN
        };
        let alpha = has_alpha.then(|| Frame::new(opacity, Edges::default(), most));
        let alpha = alpha.transpose()?;
        let mut made = Vec::new();
        if !matches!(pixels, Pixels::Plain) {
            let samples = format.layout.planes() + usize::from(has_alpha);
            // That is no more than the pictures have, which are there already.
            made.try_reserve_exact(format.width as usize * samples * S::BYTES)?;
        }
        Ok(Self {
            pixels,
            picture,
            alpha,
            made,
            is_damaged: false,
        })
    }

    /// Puts a row of a pass into the pictures.
    pub(super) fn put(&mut self, pass: &Pass, row: usize, line: &[u8]) {
        let mut made = core::mem::take(&mut self.made);
        made.clear();
        let is_right = self
            .pixels
            .make::<S>(line, pass.width, self.alpha.is_some(), &mut made);
        self.is_damaged |= !is_right;
        let samples = if made.is_empty() { line } else { &made };
        let planes = self.picture.format().layout.planes();
        let size = S::BYTES * (planes + usize::from(self.alpha.is_some()));
        for plane in 0..planes {
            spread(&mut self.picture, plane, pass, row, samples, (plane, size));
        }
        if let Some(alpha) = &mut self.alpha {
            spread(alpha, 0, pass, row, samples, (planes, size));
        }
        self.made = made;
    }

    /// Fills what is missing of these passes, of which the first one has so many rows.
    ///
    /// A pixel looks like the one next to it that came in an earlier pass. If there is none, it is gray, and all are
    /// opaque.
    pub(super) fn fill(&mut self, passes: impl Iterator<Item = Pass>, rows: usize) {
        let planes = self.picture.format().layout.planes();
        let mut rows = rows;
        for pass in passes {
            for row in rows..pass.height {
                for plane in 0..planes {
                    fill(&mut self.picture, plane, &pass, row, S::MIDDLE);
                }
                if let Some(alpha) = &mut self.alpha {
                    fill(alpha, 0, &pass, row, S::MOST);
                }
            }
            rows = 0;
        }
    }
}

/// Where the pixels of a row of a pass are among the samples of a plane, up to the end of the row.
fn place<S: Sample>(frame: &mut Frame<S>, plane: usize, y: usize) -> &mut [S] {
    let width = frame.format().width as usize;
    let stored = frame.stored_mut(plane);
    let start = y * stored.stride();
    &mut stored.into_samples()[start..][..width]
}

/// Puts one sample of each pixel of a row into a plane. `size` is how many bytes a pixel has, and `index` which of its
/// samples it is.
fn spread<S: Depth>(
    frame: &mut Frame<S>,
    plane: usize,
    pass: &Pass,
    row: usize,
    samples: &[u8],
    (index, size): (usize, usize),
) {
    let to = &mut place(frame, plane, pass.top + row * pass.down)[pass.left..];
    let start = index * S::BYTES;
    match size {
        1 => spread_pixels::<S, 1>(to, pass.across, samples, start),
        2 => spread_pixels::<S, 2>(to, pass.across, samples, start),
        3 => spread_pixels::<S, 3>(to, pass.across, samples, start),
        4 => spread_pixels::<S, 4>(to, pass.across, samples, start),
        6 => spread_pixels::<S, 6>(to, pass.across, samples, start),
        8 => spread_pixels::<S, 8>(to, pass.across, samples, start),
        _ => unreachable!("invariant: no pixel has {size} bytes"),
    }
}

/// The same for pixels of `SIZE` bytes, of which the samples start at `start`.
fn spread_pixels<S: Depth, const SIZE: usize>(
    to: &mut [S],
    across: usize,
    samples: &[u8],
    start: usize,
) {
    let pixels = samples.as_chunks::<SIZE>().0;
    if across == 1 {
        for (to, pixel) in to.iter_mut().zip(pixels) {
            *to = S::read(&pixel[start..]);
        }
    } else {
        for (to, pixel) in to.iter_mut().step_by(across).zip(pixels) {
            *to = S::read(&pixel[start..]);
        }
    }
}

/// Fills a row of a pass in a plane, with `other` if no pixel came before those of this pass.
fn fill<S: Sample>(frame: &mut Frame<S>, plane: usize, pass: &Pass, row: usize, other: S) {
    let y = pass.top + row * pass.down;
    let width = frame.format().width as usize;
    let stored = frame.stored_mut(plane);
    let stride = stored.stride();
    let samples = stored.into_samples();
    for x in (pass.left..width).step_by(pass.across) {
        // The pixels of each pass are to the right of others or below them, by as much as its first one is.
        let from = (y - pass.top) * stride + x - pass.left;
        samples[y * stride + x] = if (pass.left, pass.top) == (0, 0) {
            other
        } else {
            samples[from]
        };
    }
}

impl Pixels {
    /// Appends the samples that a row of `width` pixels stands for, if they are not its bytes. This returns whether all
    /// colors are there.
    fn make<S: Depth>(
        &self,
        line: &[u8],
        width: usize,
        has_alpha: bool,
        made: &mut Vec<u8>,
    ) -> bool {
        match self {
            Self::Plain => true,
            Self::Small { bits, key } => {
                // This makes the largest number 255: section 13.12.
                let scale = u8::MAX / (u8::MAX >> (8 - bits));
                for sample in numbers(line, *bits).take(width) {
                    made.push(sample * scale);
                    if has_alpha {
                        made.push(if Some(sample) == *key { 0 } else { u8::MAX });
                    }
                }
                true
            }
            Self::Keyed { key } => {
                let size = line.len() / width;
                let key = &key[..size];
                for pixel in line.chunks_exact(size) {
                    made.extend_from_slice(pixel);
                    let alpha = if pixel == key { 0 } else { u8::MAX };
                    made.extend((0..S::BYTES).map(|_| alpha));
                }
                true
            }
            Self::Indexed {
                bits,
                colors,
                count,
            } => {
                let mut most = 0;
                for number in numbers(line, *bits).take(width) {
                    most = most.max(number);
                    let color = colors[usize::from(number)];
                    // With a size that is known here, each is copied without a call.
                    if has_alpha {
                        made.extend_from_slice(&color);
                    } else {
                        made.extend_from_slice(&color[..3]);
                    }
                }
                usize::from(most) < *count
            }
        }
    }
}

/// The numbers of so many bits each that a row consists of: section 7.2.
fn numbers(line: &[u8], bits: u8) -> impl Iterator<Item = u8> {
    let count = 8 / bits;
    let all = u8::MAX >> (8 - bits);
    line.iter().flat_map(move |&byte| {
        (0..count)
            .rev()
            .map(move |place| byte.shr(place * bits).bitand(all))
    })
}
