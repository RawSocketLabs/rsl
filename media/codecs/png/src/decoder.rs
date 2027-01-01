//! Reads PNG images.

mod canvas;
mod chunk;
mod error;
mod header;
mod info;
mod lines;

use media_picture::{Format, Picture, Sample};

use crate::chunk::SIGNATURE;
use canvas::{Canvas, Depth};
use chunk::Chunk;
use header::{Header, Notes, Pixels};
use lines::Lines;

pub use error::Error;
pub use info::Info;

/// Decodes PNG images.
#[derive(Clone, Copy, Debug)]
pub struct Decoder {
    /// How many bytes a picture may take, together with its alpha.
    most: u64,
}

/// An image that was decoded.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Decoded {
    /// What it shows: gray, or red, green and blue, with samples of 8 or 16 bits.
    ///
    /// If there is an [`alpha`](Self::alpha), some of this may not be meant to be seen as it is.
    ///
    /// Its colors are what the file says in a `cICP` or `sRGB` chunk. If it has neither, its primaries and transfer
    /// characteristics are [unspecified](media_picture::Color::UNSPECIFIED), and most programs take them for those of
    /// sRGB. That is also so if it has a [color profile](Info::profile), which counts more than `sRGB`, but is not read
    /// here.
    pub picture: Picture,

    /// How opaque each pixel is, if the file says anything of that. It is a gray picture with the size and the bits of
    /// the other one: 0 is transparent, and the largest number opaque.
    ///
    /// It is not applied to `picture`, nor to its colors in the file. What is behind has to be mixed with them in linear
    /// light.
    pub alpha: Option<Picture>,

    /// Whether a part of the image is damaged or missing. Where nothing could be decoded, it is gray, or like what came
    /// before in an interlaced image. What was decoded may be wrong, too.
    pub is_damaged: bool,

    /// How many bytes belong to the image. Others may follow.
    pub size: usize,
}

/// A file up to where the rows of its image start.
struct Start<'a> {
    header: Header,

    /// What the chunks before the image say.
    notes: Notes<'a>,

    /// The first chunk with rows.
    first: Chunk<'a>,

    /// The file after that.
    rest: &'a [u8],
}

/// What is known of an image before its rows are read.
struct Image {
    header: Header,

    /// The format of the picture.
    format: Format,

    /// What its rows are made of.
    pixels: Pixels,

    /// Whether some of it can be transparent.
    has_alpha: bool,

    /// How many bytes it may take.
    most: u64,
}

/// An image as far as its rows could be read.
struct Read {
    picture: Picture,

    alpha: Option<Picture>,

    is_damaged: bool,
}

impl Decoder {
    /// A decoder for pictures that take up to `most` bytes, together with their alpha. Besides those it only needs memory
    /// for a few rows of the image.
    #[must_use]
    pub const fn new(most: u64) -> Self {
        Self { most }
    }

    /// Decodes the image that a file starts with.
    ///
    /// If something is wrong after the first row of the image, what there is of it is returned, and
    /// [`is_damaged`](Decoded::is_damaged) says so. Of an animation, this is the image that programs show which don't
    /// know animations.
    ///
    /// # Errors
    ///
    /// If it is no PNG image, or nothing of it can be decoded, or the picture would be too large.
    pub fn decode(&self, file: &[u8]) -> Result<Decoded, Error> {
        let Start {
            header,
            mut notes,
            first,
            rest,
        } = Start::read(file)?;
        let (pixels, has_alpha) = notes.pixels(&header)?;
        let image = Image {
            header,
            format: header.format(notes.color()),
            pixels,
            has_alpha,
            most: self.most,
        };
        let mut lines = Lines::new(&first, rest);
        let read = if header.bits == 16 {
            image.read::<u16>(&mut lines)?
        } else {
            image.read::<u8>(&mut lines)?
        };
        let (rest, are_lines_damaged) = lines.end();
        let (rest, is_end_damaged) = end(rest);
        Ok(Decoded {
            picture: read.picture,
            alpha: read.alpha,
            is_damaged: read.is_damaged || notes.is_damaged || are_lines_damaged || is_end_damaged,
            size: file.len() - rest.len(),
        })
    }
}

impl<'a> Start<'a> {
    fn read(file: &'a [u8]) -> Result<Self, Error> {
        let mut rest = match file.strip_prefix(&SIGNATURE) {
            Some(rest) => rest,
            None if SIGNATURE.starts_with(file) => return Err(Error::Short),
            None => return Err(Error::NoStart),
        };
        let header = Header::read(&Chunk::next(&mut rest)?.ok_or(Error::Short)?)?;
        let mut notes = Notes::default();
        let first = loop {
            let chunk = Chunk::next(&mut rest)?.ok_or(Error::Short)?;
            match &chunk.kind {
                b"IDAT" => break chunk,
                b"IEND" => return Err(Error::NoImage),
                _ => notes.read(&header, &chunk)?,
            }
        };
        Ok(Self {
            header,
            notes,
            first,
            rest,
        })
    }
}

impl Image {
    /// Checks how much memory the pictures need if samples have this type.
    fn check<S: Sample>(&self) -> Result<(), Error> {
        let planes = self.format.layout.planes() + usize::from(self.has_alpha);
        let size = [self.format.width, self.format.height, S::BITS.into()].map(u128::from);
        let bytes = size.iter().product::<u128>() / 8 * planes as u128;
        if bytes > self.most.into() {
            Err(Error::OverLimit(self.most))
        } else {
            Ok(())
        }
    }

    /// Reads the rows as far as they can be read.
    fn read<S: Depth>(self, lines: &mut Lines<'_>) -> Result<Read, Error> {
        self.check::<S>()?;
        lines.reserve(self.header.largest_row().ok_or(Error::Memory)?)?;
        let step = self.header.step();
        let mut pixels = Some(self.pixels);
        let mut canvas: Option<Canvas<S>> = None;
        let mut is_cut = false;
        'passes: for (index, pass) in self.header.passes().enumerate() {
            lines.start_pass();
            // An image that is too narrow for a pass has no rows in it.
            let height = if pass.width == 0 { 0 } else { pass.height };
            let size = self.header.row_size(pass.width).ok_or(Error::Memory)?;
            for row in 0..height {
                let line = lines.next(size, step);
                // Memory is only taken once there is something to put there.
                if let Some(pixels) = pixels.take_if(|_| line.is_ok()) {
                    let new = Canvas::new(self.format, pixels, self.has_alpha, self.most);
                    canvas = Some(new?);
                }
                match (line, &mut canvas) {
                    (Ok(line), Some(canvas)) => canvas.put(&pass, row, line),
                    (Err(_), Some(canvas)) => {
                        canvas.fill(self.header.passes().skip(index), row);
                        is_cut = true;
                        break 'passes;
                    }
                    (Err(error), None) => return Err(error),
                    (Ok(_), None) => unreachable!("invariant: made for the first row"),
                }
            }
        }
        let canvas = canvas.ok_or(Error::NoImage)?;
        Ok(Read {
            picture: canvas.picture.into(),
            alpha: canvas.alpha.map(Picture::from),
            is_damaged: is_cut || canvas.is_damaged,
        })
    }
}

/// Where the file ends, of which `rest` comes after the image, and whether there is something without which the image
/// can't be shown as it is meant. If nothing says that this is the end, all belongs to it.
fn end(mut rest: &[u8]) -> (&[u8], bool) {
    let mut is_damaged = false;
    while let Ok(Some(chunk)) = Chunk::next(&mut rest) {
        match &chunk.kind {
            b"IEND" => return (rest, is_damaged),
            // More than there should be.
            b"IDAT" => is_damaged |= chunk.is_wrong(),
            _ => is_damaged |= chunk.is_critical(),
        }
    }
    (&[], is_damaged)
}
