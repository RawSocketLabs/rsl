//! Reads JPEG images.

mod bits;
mod codes;
mod error;
mod finer;
mod header;
mod info;
mod scan;
mod segments;
mod usual;

use media_picture::{Frame, Picture};

use codes::Codes;
use finer::Numbers;
use header::{Colors, Header};
use scan::{Scan, Tables};
use segments::{END, Segment, find_marker};

pub use error::{Error, Feature};
pub use info::Info;

/// What is shown where nothing could be decoded. It is no color, too.
const GRAY: u8 = 128;

/// Decodes JPEG images.
///
/// Each stands on its own, also in Motion JPEG. There they may leave out the codes, and the usual ones are meant.
#[derive(Clone, Copy, Debug)]
pub struct Decoder {
    /// How many bytes a picture may take.
    most: u64,
}

/// An image that was decoded.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Decoded {
    /// What it shows.
    ///
    /// It has the planes that the file has, as [converting](Picture::rendered) or enlarging them is a step of its own.
    /// Its colors are those of sRGB, whatever a [color profile](Info::profile) in the file says.
    pub picture: Picture,

    /// Whether a part of the image is damaged or missing. Where nothing could be decoded, it is gray, and what was
    /// decoded near there may be wrong.
    pub is_damaged: bool,

    /// How many bytes belong to the image. Others may follow, and those can even be another image: some interlaced video
    /// has one for each field in a packet, and some cameras add small ones to a photograph.
    pub size: usize,
}

impl Decoder {
    /// A decoder for pictures that take up to `most` bytes. It needs little memory besides those, or twice as much again
    /// for images that get finer from scan to scan.
    #[must_use]
    pub const fn new(most: u64) -> Self {
        Self { most }
    }

    /// Decodes the image that a file or packet starts with.
    ///
    /// If something is wrong after the first block of the image was decoded, what there is of it is returned, and
    /// [`is_damaged`](Decoded::is_damaged) says so.
    ///
    /// # Errors
    ///
    /// If it is no JPEG image, or one that this crate can't read. If nothing of the image can be decoded, or the picture
    /// would be too large.
    pub fn decode(&self, file: &[u8]) -> Result<Decoded, Error> {
        let mut rest = Segment::start(file)?;
        let mut image = Image::new(self.most);
        let outcome = image.read(&mut rest);
        if let Some((numbers, frame)) = image.numbers.as_ref().zip(image.frame.as_mut()) {
            numbers.draw(frame);
        }
        let is_damaged = outcome.is_err() || image.is_damaged;
        let missing = outcome.err().unwrap_or(match image.header {
            Some(_) => Error::Damaged,
            None => Error::NoImage,
        });
        let frame = image.frame.filter(|_| image.has_blocks).ok_or(missing)?;
        Ok(Decoded {
            picture: frame.into(),
            is_damaged,
            size: file.len() - rest.len() + segments::end(rest),
        })
    }
}

/// An image, as far as it was read.
struct Image {
    /// How many bytes it may take.
    most: u64,

    /// How large the steps of the numbers are, in the order of the file.
    steps: [Option<[u16; 64]>; 4],

    /// The codes for the first number of each block and for the others.
    codes: [[Option<Codes>; 4]; 2],

    /// How many units come before each restart marker, or 0 if there are none.
    interval: u16,

    /// What its colors are.
    colors: Colors,

    /// How large it is, and its planes.
    header: Option<Header>,

    /// Its samples, once there are any.
    frame: Option<Frame<u8>>,

    /// Its numbers so far, if it gets finer from scan to scan.
    numbers: Option<Numbers>,

    /// Whether any block was decoded.
    has_blocks: bool,

    /// Whether something is wrong with it.
    is_damaged: bool,
}

impl Image {
    fn new(most: u64) -> Self {
        Self {
            most,
            steps: [None; 4],
            codes: Default::default(),
            interval: 0,
            colors: Colors::default(),
            header: None,
            frame: None,
            numbers: None,
            has_blocks: false,
            is_damaged: false,
        }
    }

    /// Reads all of it. What is left in `rest` doesn't matter for it, or comes after something that is wrong.
    fn read(&mut self, rest: &mut &[u8]) -> Result<(), Error> {
        while let Some(segment) = Segment::next(rest)? {
            self.is_damaged |= !segment.is_plain;
            let data = segment.data;
            match segment.kind {
                _ if segment.is_header() => {
                    if self.header.is_some() {
                        return Err(Error::Value("second image header"));
                    }
                    self.header = Some(Header::read(segment.kind, data)?);
                }
                0xC4 => self.read_codes(data)?,
                0xDA => {
                    self.scan(data, rest)?;
                    if self.header.as_ref().is_some_and(Header::is_complete) {
                        return Ok(());
                    }
                }
                0xDB => self.read_steps(data)?,
                0xDD => {
                    let data = data
                        .try_into()
                        .map_err(|_| Error::Value("restart interval"))?;
                    self.interval = u16::from_be_bytes(data);
                }
                0xE0..=0xEF => self.colors.read(segment.kind, data),
                // The height again, and a comment.
                0xDC | 0xFE => {}
                _ => return Err(Error::Value("marker")),
            }
        }
        // Not all of it came. An image that gets finer may end before the last scan, but it has to say so.
        let is_end = find_marker(rest).is_some_and(|(kind, ..)| kind == END);
        self.is_damaged |= !(is_end && self.header.as_ref().is_some_and(Header::has_planes));
        Ok(())
    }

    /// Reads tables of codes (section B.2.4.2).
    fn read_codes(&mut self, mut data: &[u8]) -> Result<(), Error> {
        const WRONG: Error = Error::Value("Huffman table");
        while let Some((&[kind, ref lengths @ ..], after)) = data.split_first_chunk::<17>() {
            let count = lengths.iter().map(|&count| usize::from(count)).sum();
            let (values, after) = after.split_at_checked(count).ok_or(WRONG)?;
            let tables = self.codes.get_mut(usize::from(kind / 16)).ok_or(WRONG)?;
            let table = tables.get_mut(usize::from(kind % 16)).ok_or(WRONG)?;
            *table = Some(Codes::new(lengths, values)?);
            data = after;
        }
        if data.is_empty() { Ok(()) } else { Err(WRONG) }
    }

    /// Reads tables of steps (section B.2.4.1).
    fn read_steps(&mut self, mut data: &[u8]) -> Result<(), Error> {
        const WRONG: Error = Error::Value("quantization table");
        while let Some((&kind, after)) = data.split_first() {
            let table = self.steps.get_mut(usize::from(kind % 16)).ok_or(WRONG)?;
            let mut steps = [0; 64];
            match kind / 16 {
                0 => {
                    let (bytes, after) = after.split_first_chunk::<64>().ok_or(WRONG)?;
                    steps = bytes.map(u16::from);
                    data = after;
                }
                // The standard only has these for samples of 12 bits, but some programs write them for 8, too.
                1 => {
                    let (bytes, after) = after.split_first_chunk::<128>().ok_or(WRONG)?;
                    let (pairs, _) = bytes.as_chunks::<2>();
                    for (step, &pair) in steps.iter_mut().zip(pairs) {
                        *step = u16::from_be_bytes(pair);
                    }
                    data = after;
                }
                _ => return Err(WRONG),
            }
            if steps.contains(&0) {
                return Err(WRONG);
            }
            *table = Some(steps);
        }
        Ok(())
    }

    /// Decodes the scan with this header, and takes its data away from `rest`.
    fn scan(&mut self, data: &[u8], rest: &mut &[u8]) -> Result<(), Error> {
        let header = self.header.as_mut().ok_or(Error::Missing("image header"))?;
        let parts = header.scan(data)?;
        for part in &parts.planes {
            for (kind, number) in part.codes.iter().enumerate() {
                let Some(number) = *number else {
                    continue;
                };
                let table = &mut self.codes[kind][number];
                if table.is_none() {
                    *table = Some(usual::codes(kind == 0, number)?);
                }
            }
        }
        let frame = if let Some(frame) = &mut self.frame {
            frame
        } else {
            // What the colors are may only be said after the header.
            let (format, hidden) = header.format(self.colors)?;
            let mut frame = Frame::new(format, hidden, self.most)?;
            for plane in 0..format.layout.planes() {
                frame.stored_mut(plane).into_samples().fill(GRAY);
            }
            if header.is_progressive {
                self.numbers = Some(Numbers::new(&mut frame)?);
            }
            self.frame.insert(frame)
        };
        let tables = Tables {
            steps: &self.steps,
            codes: &self.codes,
        };
        let scan = Scan::new(&parts, tables)?;
        let outcome = if let Some(numbers) = &mut self.numbers {
            numbers.keep_steps(&scan);
            scan.decode(self.interval, rest, numbers)
        } else {
            scan.decode(self.interval, rest, frame)
        };
        self.has_blocks |= outcome.has_blocks;
        self.is_damaged |= outcome.is_damaged;
        Ok(())
    }
}
