//! What a file says of an image and its planes.

use alloc::vec::Vec;
use core::mem;

use media_picture::{Color, Edges, Format, Layout, Range, Siting};

use super::{Error, Feature};

/// How large an image is, and its planes (section B.2.2).
#[derive(Clone, Debug)]
pub(super) struct Header {
    /// Whether each scan only has a part of the numbers of its blocks.
    pub(super) is_progressive: bool,

    /// How many pixels are in a row. Never 0.
    width: u16,

    /// How many rows there are. Never 0.
    height: u16,

    /// One or three.
    planes: Vec<Plane>,

    /// How many blocks the scans so far have gone through.
    visited: u64,
}

/// What a file says of a plane.
#[derive(Clone, Copy, Debug)]
struct Plane {
    /// What scans call it.
    name: u8,

    /// How many blocks it has in each unit, across and down: 1 to 4.
    blocks: (usize, usize),

    /// Which table its steps are from.
    steps: usize,

    /// How many of the lowest bits of each number are still missing, in the order of the file, or [`ALL`].
    missing: [u8; 64],
}

/// How many blocks all scans of an image may go through. More than 2,000 scans are possible, and each takes time for all
/// of its blocks, however little data it has. Programs write about ten.
const MOST_VISITS: u64 = 1 << 28;

/// Large images may go through all of their blocks this often instead.
const MOST_ROUNDS: u64 = 16;

/// There was no scan with this number so far.
const ALL: u8 = u8::MAX;

/// Which part of the numbers of each block a scan has (section G.1.1.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Band {
    /// Where they start, in the order of the file. The first number always comes alone.
    pub(super) start: usize,

    /// Where they end.
    pub(super) end: usize,

    /// How many of their lowest bits are left out.
    pub(super) low: u8,

    /// Whether an earlier scan had them, and this one only has the next bit of each.
    pub(super) is_finer: bool,
}

/// What the header of a scan says, together with that of the image.
#[derive(Clone, Debug)]
pub(super) struct Parts {
    /// How many units there are in a row.
    pub(super) across: usize,

    /// How many rows of them there are.
    pub(super) down: usize,

    /// The planes in it.
    pub(super) planes: Vec<Part>,

    /// Which of their numbers are in it.
    pub(super) band: Band,
}

/// What it says of a plane.
#[derive(Clone, Copy, Debug)]
pub(super) struct Part {
    /// Which one it is, from 0 on.
    pub(super) plane: usize,

    /// How many of its blocks are in each unit, across and down.
    pub(super) blocks: (usize, usize),

    /// Which table its steps are from.
    pub(super) steps: usize,

    /// Which tables its codes are from: for the first number of each block, and for the others. There are none for what
    /// the scan doesn't have.
    pub(super) codes: [Option<usize>; 2],
}

/// What tells which colors an image has.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Colors {
    /// Whether it says that it is a JFIF file, which are never red, green and blue.
    is_jfif: bool,

    /// Whether Adobe's marker says that the planes are red, green and blue, if there is any.
    are_plain: Option<bool>,
}

impl Colors {
    /// Reads what a program has added.
    pub(super) fn read(&mut self, kind: u8, data: &[u8]) {
        match (kind, data) {
            (0xE0, [b'J', b'F', b'I', b'F', 0, ..]) => self.is_jfif = true,
            // After its name come a version, two numbers of 16 bits, and how colors were converted.
            (0xEE, [b'A', b'd', b'o', b'b', b'e', _, _, _, _, _, _, kind, ..]) => {
                self.are_plain = Some(*kind == 0);
            }
            _ => {}
        }
    }
}

impl Part {
    /// Where the blocks are that it has in the unit at this place: from the left and from the top.
    #[inline]
    pub(super) fn places(self, (x, y): (usize, usize)) -> impl Iterator<Item = (usize, usize)> {
        let (across, down) = self.blocks;
        let rows = down * y..down * (y + 1);
        rows.flat_map(move |top| (across * x..across * (x + 1)).map(move |left| (left, top)))
    }
}

impl Band {
    /// All of them, as in every image that is not progressive.
    const WHOLE: Self = Self {
        start: 0,
        end: 64,
        low: 0,
        is_finer: false,
    };

    /// Reads the end of the header of a scan. There is none for what the standard forbids.
    fn read([start, last, bits]: [u8; 3]) -> Option<Self> {
        let (high, low) = (bits / 16, bits % 16);
        let is_right = if start == 0 {
            last == 0
        } else {
            (start..64).contains(&last)
        };
        let is_next = high == 0 || high == low + 1;
        (is_right && is_next && low <= 13).then_some(Self {
            start: start.into(),
            end: usize::from(last) + 1,
            low,
            is_finer: high > 0,
        })
    }

    /// The bits with the numbers of these places.
    pub(super) const fn mask(self) -> u64 {
        (u64::MAX << self.start) & (u64::MAX >> (64 - self.end))
    }

    /// Which kinds of codes are needed for it: those for the first number of each block, and those for the others.
    const fn needs(self) -> [bool; 2] {
        // One more bit of the first number has no code.
        [self.start == 0 && !self.is_finer, self.end > 1]
    }
}

impl Plane {
    /// Whether a scan with this can be the next one for it. That with the first numbers comes before all others.
    fn can_take(&self, band: Band) -> bool {
        let before = if band.is_finer { band.low + 1 } else { ALL };
        let missing = &self.missing[band.start..band.end];
        let is_started = band.start == 0 || self.missing[0] != ALL;
        is_started && missing.iter().all(|&missing| missing == before)
    }
}

impl Header {
    /// Reads what belongs to a marker of this kind, which is one of those for a header.
    pub(super) fn read(kind: u8, data: &[u8]) -> Result<Self, Error> {
        const WRONG: Error = Error::Value("image header");
        match kind {
            0xC0..=0xC2 => {}
            0xC3 => return Err(Error::Unsupported(Feature::Lossless)),
            0xC5..=0xC7 | 0xCD..=0xCF | 0xDE | 0xDF => {
                return Err(Error::Unsupported(Feature::Hierarchical));
            }
            0xC9..=0xCC => return Err(Error::Unsupported(Feature::Arithmetic)),
            _ => return Err(Error::Value("marker")),
        }
        let [bits, h0, h1, w0, w1, count, planes @ ..] = data else {
            return Err(Error::Short);
        };
        if *bits != 8 {
            return Err(Error::Unsupported(Feature::Bits(*bits)));
        }
        if planes.len() != 3 * usize::from(*count) {
            return Err(WRONG);
        }
        if !matches!(count, 1 | 3) {
            return Err(Error::Unsupported(Feature::Planes(*count)));
        }
        let [width, height] = [[*w0, *w1], [*h0, *h1]].map(u16::from_be_bytes);
        if height == 0 {
            return Err(Error::Unsupported(Feature::LaterHeight));
        }
        if width == 0 {
            return Err(WRONG);
        }
        let mut read = Vec::new();
        for &[name, blocks, steps] in planes.as_chunks::<3>().0 {
            let blocks = (usize::from(blocks / 16), usize::from(blocks % 16));
            if !(1..=4).contains(&blocks.0) || !(1..=4).contains(&blocks.1) || steps > 3 {
                return Err(WRONG);
            }
            read.push(Plane {
                name,
                // An only plane has one block in each unit, whatever this says (section A.2.2).
                blocks: if *count == 1 { (1, 1) } else { blocks },
                steps: steps.into(),
                missing: [ALL; 64],
            });
        }
        Ok(Self {
            is_progressive: kind == 0xC2,
            width,
            height,
            planes: read,
            visited: 0,
        })
    }

    /// Whether there was all of each plane.
    pub(super) fn is_complete(&self) -> bool {
        let mut planes = self.planes.iter();
        planes.all(|plane| plane.missing == [0; 64])
    }

    /// Whether there was something of each plane that can be shown.
    pub(super) fn has_planes(&self) -> bool {
        self.planes.iter().all(|plane| plane.missing[0] != ALL)
    }

    /// The format of a picture with the same planes, and what has to be stored around it for whole units.
    pub(super) fn format(&self, colors: Colors) -> Result<(Format, Edges), Error> {
        let layout = self.layout(colors)?;
        let mut format = Format::new(self.width.into(), self.height.into(), layout, 8);
        format.color = Color {
            range: Range::Full,
            // Those of ITU-R BT.601 (ITU-T T.871, clause 7).
            matrix: if layout == Layout::Rgb { 0 } else { 5 },
            ..Color::SRGB
        };
        format.siting = Siting::Center;
        let (across, down) = self.most_blocks();
        let hidden = |size: u16, blocks: usize| {
            let size = u32::from(size);
            // At most 32.
            let unit = u32::try_from(8 * blocks).unwrap_or(8);
            size.next_multiple_of(unit) - size
        };
        let hidden = Edges {
            right: hidden(self.width, across),
            bottom: hidden(self.height, down),
            ..Edges::default()
        };
        Ok((format, hidden))
    }

    /// Which planes there are.
    fn layout(&self, colors: Colors) -> Result<Layout, Error> {
        const OTHER: Error = Error::Unsupported(Feature::Sampling);
        let [first, second, third] = self.planes[..] else {
            return Ok(Layout::Gray);
        };
        let (across, down) = self.most_blocks();
        // How many samples of the first plane one of these stands for.
        let step = |plane: Plane| {
            let is_whole = across % plane.blocks.0 == 0 && down % plane.blocks.1 == 0;
            is_whole.then_some((across / plane.blocks.0, down / plane.blocks.1))
        };
        if step(first) != Some((1, 1)) || step(second) != step(third) {
            return Err(OTHER);
        }
        let names = [first.name, second.name, third.name];
        let are_plain = !colors.is_jfif && colors.are_plain.unwrap_or(names == *b"RGB");
        match (step(second), are_plain) {
            (Some((1, 1)), true) => Ok(Layout::Rgb),
            (Some((1, 1)), false) => Ok(Layout::Yuv444),
            (Some((2, 1)), false) => Ok(Layout::Yuv422),
            (Some((1, 2)), false) => Ok(Layout::Yuv440),
            (Some((2, 2)), false) => Ok(Layout::Yuv420),
            (Some((4, 1)), false) => Ok(Layout::Yuv411),
            _ => Err(OTHER),
        }
    }

    /// The most blocks that any plane has in each unit, across and down.
    fn most_blocks(&self) -> (usize, usize) {
        let blocks = self.planes.iter().map(|plane| plane.blocks);
        blocks.fold((1, 1), |most, blocks| {
            (most.0.max(blocks.0), most.1.max(blocks.1))
        })
    }

    /// Reads the header of a scan (section B.2.3). It has to go on where those before it have left off.
    ///
    /// Several planes share units, of which the last ones can go beyond the image. A plane that is alone has one block
    /// in each, and only as many as it needs (section A.2).
    pub(super) fn scan(&mut self, data: &[u8]) -> Result<Parts, Error> {
        const WRONG: Error = Error::Value("scan header");
        let (&count, rest) = data.split_first().ok_or(Error::Short)?;
        let (names, &band) = rest.split_last_chunk::<3>().ok_or(Error::Short)?;
        let band = if self.is_progressive {
            // Only the first numbers of several planes may come together.
            let band = Band::read(band).filter(|band| band.start == 0 || count == 1);
            band.ok_or(WRONG)?
        } else {
            // This says nothing new then, and some programs write something else.
            Band::WHOLE
        };
        if count == 0 || names.len() != 2 * usize::from(count) {
            return Err(WRONG);
        }
        let most = self.most_blocks();
        let [first, others] = band.needs();
        let mut planes = Vec::new();
        for &[name, codes] in names.as_chunks::<2>().0 {
            let mut all = self.planes.iter_mut().enumerate();
            let found = all.find(|(_, plane)| plane.name == name && plane.can_take(band));
            let (index, plane) = found.ok_or(WRONG)?;
            plane.missing[band.start..band.end].fill(band.low);
            if codes / 16 > 3 || codes % 16 > 3 {
                return Err(WRONG);
            }
            planes.push(Part {
                plane: index,
                blocks: plane.blocks,
                steps: plane.steps,
                codes: [
                    first.then_some(usize::from(codes / 16)),
                    others.then_some(usize::from(codes % 16)),
                ],
            });
        }

        let (width, height) = (usize::from(self.width), usize::from(self.height));
        let (mut across, mut down) = (width.div_ceil(8 * most.0), height.div_ceil(8 * most.1));
        let all = self.planes.iter().map(|plane| plane.blocks);
        let all = visits(across, down, all);
        if let [only] = &mut planes[..] {
            let blocks = mem::replace(&mut only.blocks, (1, 1));
            across = (width * blocks.0).div_ceil(most.0).div_ceil(8);
            down = (height * blocks.1).div_ceil(most.1).div_ceil(8);
        } else {
            let blocks = planes.iter().map(|part| part.blocks.0 * part.blocks.1);
            if blocks.sum::<usize>() > 10 {
                return Err(WRONG);
            }
        }
        self.visited += visits(across, down, planes.iter().map(|part| part.blocks));
        if self.visited > MOST_VISITS.max(MOST_ROUNDS * all) {
            return Err(Error::Value("number of scans"));
        }
        Ok(Parts {
            across,
            down,
            planes,
            band,
        })
    }
}

/// How many blocks there are in so many units, of which each has these of each plane.
fn visits(across: usize, down: usize, blocks: impl Iterator<Item = (usize, usize)>) -> u64 {
    let unit: usize = blocks.map(|(across, down)| across * down).sum();
    [across, down, unit]
        .map(|count| count as u64)
        .iter()
        .product()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many scans of an image with a plane of this size are taken, each for one bit of one of the numbers.
    fn scans(size: u16) -> usize {
        let [high, low] = size.to_be_bytes();
        let data = [8, high, low, high, low, 1, 1, 0x11, 0];
        let mut header = Header::read(0xC2, &data).unwrap();
        let of = |place: u8| {
            let first = [1, 1, 0, place, place, 13];
            let finer = (0..13)
                .rev()
                .map(move |low| [1, 1, 0, place, place, (low + 1) << 4 | low]);
            core::iter::once(first).chain(finer)
        };
        (0..64)
            .flat_map(of)
            .take_while(|data| header.scan(data).is_ok())
            .count()
    }

    #[test]
    fn large_images_have_fewer_scans() {
        assert_eq!(scans(8), 64 * 14);
        // 2^20 and 2^24 blocks, and a few less than 2^26.
        assert_eq!(scans(8192), 256);
        assert_eq!(scans(32_768), 16);
        assert_eq!(scans(65_535), 16);
    }
}
