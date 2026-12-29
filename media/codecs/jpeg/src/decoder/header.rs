//! What a file says of an image and its planes.

use alloc::vec::Vec;
use core::mem;

use media_picture::{Color, Edges, Format, Layout, Range, Siting};

use super::{Error, Feature};

/// How large an image is, and its planes (section B.2.2).
#[derive(Clone, Debug)]
pub(super) struct Header {
    /// How many pixels are in a row. Never 0.
    width: u16,

    /// How many rows there are. Never 0.
    height: u16,

    /// One or three.
    planes: Vec<Plane>,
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

    /// Whether there was a scan with it.
    is_done: bool,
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

    /// Which tables its codes are from: for the first number of each block, and for the others.
    pub(super) codes: [usize; 2],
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

impl Header {
    /// Reads what belongs to a marker of this kind, which is one of those for a header.
    pub(super) fn read(kind: u8, data: &[u8]) -> Result<Self, Error> {
        const WRONG: Error = Error::Value("image header");
        match kind {
            0xC0 | 0xC1 => {}
            0xC2 => return Err(Error::Unsupported(Feature::Progressive)),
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
                is_done: false,
            });
        }
        Ok(Self {
            width,
            height,
            planes: read,
        })
    }

    /// Whether there was a scan with each plane.
    pub(super) fn is_complete(&self) -> bool {
        self.planes.iter().all(|plane| plane.is_done)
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

    /// Reads the header of a scan (section B.2.3). None of its planes may have been in one before.
    ///
    /// Several planes share units, of which the last ones can go beyond the image. A plane that is alone has one block
    /// in each, and only as many as it needs (section A.2).
    pub(super) fn scan(&mut self, data: &[u8]) -> Result<Parts, Error> {
        const WRONG: Error = Error::Value("scan header");
        let (&count, rest) = data.split_first().ok_or(Error::Short)?;
        // The last three bytes only say something in progressive images, and some programs write others here.
        let (names, _) = rest.split_last_chunk::<3>().ok_or(Error::Short)?;
        if count == 0 || names.len() != 2 * usize::from(count) {
            return Err(WRONG);
        }
        let most = self.most_blocks();
        let mut planes = Vec::new();
        for &[name, codes] in names.as_chunks::<2>().0 {
            let mut all = self.planes.iter_mut().enumerate();
            let found = all.find(|(_, plane)| plane.name == name && !plane.is_done);
            let (index, plane) = found.ok_or(WRONG)?;
            plane.is_done = true;
            if codes / 16 > 3 || codes % 16 > 3 {
                return Err(WRONG);
            }
            planes.push(Part {
                plane: index,
                blocks: plane.blocks,
                steps: plane.steps,
                codes: [codes / 16, codes % 16].map(usize::from),
            });
        }

        let (width, height) = (usize::from(self.width), usize::from(self.height));
        if let [only] = &mut planes[..] {
            let blocks = mem::replace(&mut only.blocks, (1, 1));
            return Ok(Parts {
                across: (width * blocks.0).div_ceil(most.0).div_ceil(8),
                down: (height * blocks.1).div_ceil(most.1).div_ceil(8),
                planes,
            });
        }
        let blocks = planes.iter().map(|part| part.blocks.0 * part.blocks.1);
        if blocks.sum::<usize>() > 10 {
            return Err(WRONG);
        }
        Ok(Parts {
            across: width.div_ceil(8 * most.0),
            down: height.div_ceil(8 * most.1),
            planes,
        })
    }
}
