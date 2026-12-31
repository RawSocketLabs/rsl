//! Reads the macroblocks of a slice and makes samples from them (sections 7.3.5, 8.3 and 8.5).

mod direct;
mod inter;
mod near;

use alloc::boxed::Box;
use alloc::sync::Arc;
use core::mem;
use core::ops::{BitAnd, BitOrAssign, Shl, Shr};

use media_picture::Layout;

use crate::bits::Bits;
use crate::decoder::arithmetic::Arithmetic;
use crate::decoder::canvas::{Canvas, Pixel};
use crate::decoder::contexts::{Contexts, Residuals};
use crate::decoder::kept::Lists;
use crate::decoder::levels::Levels;
use crate::decoder::macroblock::near::{Near, Usable};
use crate::decoder::motion::Motion;
use crate::decoder::picture::{Building, Coding, Macroblock, Settings};
use crate::decoder::predict::Mode;
use crate::decoder::quantizer::Quantizer;
use crate::decoder::transform::{Scales, Scan, Transform};
use crate::{Entropy, Error, PictureSet, Slice, SliceKind, Structure};

/// Where each block of 4x4 is in a macroblock, in the order in which they are stored: its column and its row.
pub(crate) const PLACES: [(usize, usize); 16] = [
    (0, 0),
    (1, 0),
    (0, 1),
    (1, 1),
    (2, 0),
    (3, 0),
    (2, 1),
    (3, 1), //
    (0, 2),
    (1, 2),
    (0, 3),
    (1, 3),
    (2, 2),
    (3, 2),
    (2, 3),
    (3, 3),
];

/// The same for blocks of color, of which there are two in a row.
const COLOR_PLACES: [(usize, usize); 8] = [
    (0, 0),
    (1, 0),
    (0, 1),
    (1, 1),
    (0, 2),
    (1, 2),
    (0, 3),
    (1, 3),
];

/// `coded_block_pattern` for each number that stands for it, in macroblocks that don't depend on other pictures (table
/// 9-4 a).
const PATTERNS: [u8; 48] = [
    47, 31, 15, 0, 23, 27, 29, 30, 7, 11, 13, 14, 39, 43, 45, 46, 16, 3, 5, 10, 12, 19, 21,
    26, //
    28, 35, 37, 42, 44, 1, 2, 4, 8, 17, 18, 20, 24, 6, 9, 22, 25, 32, 33, 34, 36, 40, 38, 41,
];

/// The same in gray and 4:4:4 (table 9-4 b).
const GRAY_PATTERNS: [u8; 16] = [15, 0, 7, 11, 13, 14, 3, 5, 10, 12, 1, 2, 4, 8, 6, 9];

/// The same as [`PATTERNS`] for those that do.
pub(crate) const INTER_PATTERNS: [u8; 48] = [
    0, 16, 1, 2, 4, 8, 32, 3, 5, 10, 12, 15, 47, 7, 11, 13, 14, 6, 9, 31, 35, 37, 42, 44, //
    33, 34, 36, 40, 39, 43, 45, 46, 17, 18, 20, 24, 19, 21, 26, 28, 23, 27, 29, 30, 22, 25, 38, 41,
];

/// The same as [`GRAY_PATTERNS`] for those that do.
const GRAY_INTER_PATTERNS: [u8; 16] = [0, 1, 2, 4, 8, 3, 5, 10, 12, 15, 7, 11, 13, 14, 6, 9];

/// The block of color that each DC level belongs to in 4:2:2, in the order in which they are stored. The blocks count
/// row by row (section 8.5.11.1).
const DC_EIGHT: [usize; 8] = [0, 2, 1, 4, 6, 3, 5, 7];

/// What slices need while they are decoded, and what is the same for many of them.
pub(crate) struct Tools {
    /// The scaled frequencies of a macroblock, all 0 between two of them. There are 256 for each plane, in blocks of 16
    /// or 64, and in each block one row after the other.
    frequencies: Box<[i32; 768]>,

    /// Those of the slice, if it has any.
    contexts: Box<Contexts>,

    /// The scales that go with a picture parameter set.
    scales: Option<(Arc<PictureSet>, Box<Scales>)>,
}

impl Tools {
    pub(crate) fn new() -> Self {
        Self {
            frequencies: Box::new([0; 768]),
            contexts: Box::new(Contexts::new()),
            scales: None,
        }
    }

    /// The frequencies, the contexts, and the scales for a picture parameter set.
    fn with(&mut self, set: &Arc<PictureSet>) -> (&mut [i32; 768], &mut Contexts, &Scales) {
        if self
            .scales
            .as_ref()
            .is_some_and(|(old, _)| !Arc::ptr_eq(old, set))
        {
            self.scales = None;
        }
        let make = || (Arc::clone(set), Box::new(Scales::new(&set.scaling)));
        let (_, scales) = self.scales.get_or_insert_with(make);
        (&mut self.frequencies, &mut self.contexts, scales)
    }
}

/// Where the numbers of a slice come from.
enum Source<'a> {
    /// Each has its own bits (CAVLC).
    Codes(Bits<'a>),

    /// They share bits (CABAC).
    Arithmetic(Arithmetic<'a>),
}

/// Reads a slice.
struct Reader<'a, S> {
    picture: &'a mut Building<S>,
    source: Source<'a>,
    frequencies: &'a mut [i32; 768],
    scales: &'a Scales,
    levels: Levels,

    /// Where levels go.
    scan: &'static Scan,

    /// Which contexts are for them.
    residuals: &'static Residuals,

    slice: &'a Slice,

    /// The pictures that it can refer to.
    references: &'a Lists<S>,

    /// Counts the slices of the picture from 1 on.
    number: u32,

    /// Whether the macroblock has the rows of one field. In a picture with pairs, that is so for both of a pair or for
    /// neither.
    is_field: bool,

    /// Whether the stream said so for the current pair.
    is_told: bool,

    /// The plane that the slice is for, which is 0 unless they are stored separately.
    plane: usize,

    /// How many planes are stored like the first one: 3 in 4:4:4, and else 1.
    alike: usize,

    /// How many rows of two blocks of 4x4 a macroblock has in each plane of color, if there are any that are not
    /// stored like the first plane.
    color_rows: Option<usize>,

    /// That of the last macroblock, or of the slice.
    quantizer: Quantizer,

    /// Whether the last macroblock changed it.
    has_step: bool,
}

/// Where a macroblock is, and what is known about it.
struct Current {
    /// Its number among [`Building::macroblocks`].
    index: usize,

    /// The column of macroblocks that it is in.
    column: usize,

    /// The row of macroblocks that it is in. In a field, only the rows of that field count.
    row: usize,

    /// The field that it belongs to, if not to a whole frame.
    field: Option<usize>,

    near: Near,

    usable: Usable,

    macroblock: Macroblock,

    /// Which blocks of 4x4 of each plane have any frequencies, one bit for each in the order in which they are stored.
    coded: [u16; 3],
}

impl<S: Pixel> Building<S> {
    /// Decodes the macroblocks of a slice that can refer to these pictures. Those before the one with an error are
    /// kept.
    pub(crate) fn decode(
        &mut self,
        slice: &Slice,
        references: &Lists<S>,
        bits: Bits<'_>,
        tools: &mut Tools,
    ) -> Result<(), Error> {
        self.expect_motion(slice.lists.len())?;
        let (frequencies, contexts, scales) = tools.with(&slice.picture);
        let set = &slice.sequence;
        let sample_bits = set.luma_bits.max(set.chroma_bits);
        let source = match slice.picture.entropy {
            Entropy::Cavlc => Source::Codes(bits),
            Entropy::Cabac => {
                contexts.start(slice.quantizer, slice.cabac_table);
                Source::Arithmetic(Arithmetic::new(bits, contexts, sample_bits)?)
            }
        };
        let left = self.left;
        self.slices.push(Settings::from(slice));
        // There is at least one macroblock for each slice, and far fewer than 2^32 of them.
        let number = u32::try_from(self.slices.len()).unwrap_or(u32::MAX);
        let layout = if set.has_separate_planes {
            Layout::Gray
        } else {
            set.layout
        };
        let is_field = slice.structure != Structure::Frame;
        let mut reader = Reader {
            source,
            frequencies,
            scales,
            levels: Levels::new(sample_bits),
            scan: if is_field { &Scan::FIELD } else { &Scan::FRAME },
            residuals: if is_field {
                &Residuals::FIELD
            } else {
                &Residuals::FRAME
            },
            slice,
            references,
            number,
            is_field,
            is_told: false,
            plane: slice.plane.into(),
            alike: if layout == Layout::Yuv444 { 3 } else { 1 },
            color_rows: match layout {
                Layout::Yuv420 => Some(2),
                Layout::Yuv422 => Some(4),
                _ => None,
            },
            quantizer: Quantizer::new(slice.quantizer, set.luma_bits, set.chroma_bits),
            has_step: false,
            picture: self,
        };
        let result = reader.read();
        if result.is_err() {
            tools.frequencies.fill(0);
        }
        if self.left == left {
            // No macroblock has its number.
            self.slices.pop();
        }
        result
    }
}

impl<S: Pixel> Reader<'_, S> {
    /// All macroblocks of the slice.
    fn read(&mut self) -> Result<(), Error> {
        let mut address = self.slice.first as usize;

        // Whether the next macroblock is skipped, if it had to be known early.
        let mut ahead = None;
        loop {
            self.enter(address);
            let mut is_skipped = false;
            if self.slice.kind != SliceKind::I {
                match &mut self.source {
                    Source::Codes(bits) => {
                        let most = self.picture.size.saturating_sub(address);
                        let most = u32::try_from(most).unwrap_or(u32::MAX);
                        let count = bits.number_to(most, "mb_skip_run")?;
                        let is_end = count > 0 && !bits.is_more();
                        for rest in (0..count).rev() {
                            self.enter(address);
                            if rest == 0 && !is_end && self.is_first(address) {
                                // The other one of the pair isn't skipped, and what it says is for both.
                                self.read_is_field(address)?;
                            }
                            let current = self.start(address)?;
                            self.skip(current);
                            address += 1;
                        }
                        if is_end {
                            return Ok(());
                        }
                        self.enter(address);
                    }
                    Source::Arithmetic(_) => {
                        is_skipped = match ahead.take() {
                            Some(is_skipped) => is_skipped,
                            None => self.read_is_skipped(address)?,
                        };
                        if is_skipped && self.is_first(address) {
                            let is_other = self.read_is_skipped(address + 1)?;
                            if !is_other {
                                self.read_is_field(address)?;
                            }
                            ahead = Some(is_other);
                        }
                    }
                }
            }
            if self.picture.has_pairs && !is_skipped && !self.is_told {
                self.read_is_field(address)?;
            }
            let current = self.start(address)?;
            if is_skipped {
                self.skip(current);
            } else {
                self.read_macroblock(current)?;
            }
            let is_first = self.is_first(address);
            address += 1;
            match &mut self.source {
                Source::Codes(bits) => {
                    if !bits.is_more() {
                        return Ok(());
                    }
                }
                Source::Arithmetic(all) => {
                    all.check()?;
                    if !is_first && all.ends() {
                        return all.stop().finish_after();
                    }
                }
            }
        }
    }

    /// Whether the macroblock with this number is the first one of a pair.
    const fn is_first(&self, address: usize) -> bool {
        self.picture.has_pairs && address.is_multiple_of(2)
    }

    /// The first macroblocks of the pairs on the left of a pair and above it, if they are in the same slice. `address` is
    /// the number of one of the macroblocks in it.
    fn pairs_near(&self, address: usize) -> [Option<usize>; 2] {
        let width = self.picture.width;
        let place = self.picture.place(address - address % 2);
        let near = |is_there: bool, distance: usize| {
            let other = is_there.then(|| self.plane * self.picture.size + place - distance)?;
            let is_same = self.picture.macroblocks.get(other)?.slice == self.number;
            is_same.then_some(other)
        };
        [
            near(!place.is_multiple_of(width), 1),
            near(place >= 2 * width, 2 * width),
        ]
    }

    /// Before the first macroblock of a pair: both have rows like those next to them, as long as nothing else is said.
    fn enter(&mut self, address: usize) {
        if self.is_first(address) {
            let [left, above] = self.pairs_near(address);
            let like = left.or(above);
            self.set_rows(like.is_some_and(|like| self.picture.macroblocks[like].is_field));
            self.is_told = false;
        }
    }

    /// Reads whether both macroblocks of a pair have the rows of one field each.
    fn read_is_field(&mut self, address: usize) -> Result<(), Error> {
        let near = self.pairs_near(address);
        let is_field = match &mut self.source {
            Source::Codes(bits) => bits.flag()?,
            Source::Arithmetic(all) => {
                let is_so = |&pair: &usize| self.picture.macroblocks[pair].is_field;
                all.is_field(near.iter().flatten().filter(|&pair| is_so(pair)).count())
            }
        };
        self.set_rows(is_field);
        self.is_told = true;
        Ok(())
    }

    /// Expects levels for macroblocks with the rows of one field, or with all rows.
    const fn set_rows(&mut self, is_field: bool) {
        self.is_field = is_field;
        (self.scan, self.residuals) = if is_field {
            (&Scan::FIELD, &Residuals::FIELD)
        } else {
            (&Scan::FRAME, &Residuals::FRAME)
        };
    }

    /// Reads a macroblock.
    fn read_macroblock(&mut self, mut current: Current) -> Result<(), Error> {
        self.forget_motion(&current);
        // Those that depend on other pictures come first.
        let others = match self.slice.kind {
            SliceKind::I => 0,
            SliceKind::P => 5,
            SliceKind::B => 23,
        };
        let kind = match &mut self.source {
            Source::Codes(bits) => bits.small(others + 25, "mb_type")?,
            Source::Arithmetic(all) => {
                let is_counted = |other: &Macroblock| match self.slice.kind {
                    SliceKind::B => !matches!(other.coding, Coding::Direct | Coding::Skipped),
                    _ => other.coding != Coding::Blocks,
                };
                let near = current.near.which(&self.picture.macroblocks, is_counted);
                let near = near.count_ones() as usize;
                match self.slice.kind {
                    SliceKind::I => all.kind(near),
                    SliceKind::P => all.kind_in_p(),
                    SliceKind::B => all.kind_in_b(near),
                }
            }
        };
        match kind.checked_sub(others) {
            None => self.read_inter(&mut current, kind)?,
            Some(25) => self.read_samples(&mut current)?,
            Some(kind) => self.read_predicted(&mut current, kind)?,
        }
        // Anything else is only made of what the stream doesn't have.
        if let Source::Arithmetic(all) = &self.source {
            all.check()?;
        }
        self.store(&current);
        Ok(())
    }

    /// Makes a macroblock one that comes from no other picture. A broken one can have been there before.
    fn forget_motion(&mut self, current: &Current) {
        for motion in &mut self.picture.motion {
            if let Some(motion) = motion.get_mut(current.index) {
                *motion = Motion::NONE;
            }
        }
    }

    /// Keeps what is known about a macroblock that is done.
    fn store(&mut self, current: &Current) {
        self.picture.macroblocks[current.index] = current.macroblock;
        self.picture.left -= 1;
    }

    /// Finds out where a macroblock is, and what is next to it.
    fn start(&self, address: usize) -> Result<Current, Error> {
        let Building {
            macroblocks,
            width,
            size,
            has_pairs,
            ..
        } = &*self.picture;
        if address >= *size {
            return Err(Error::Value("macroblock address"));
        }
        let place = self.picture.place(address);
        let index = self.plane * size + place;
        if macroblocks[index].slice != 0 {
            return Err(Error::Value("macroblock address"));
        }
        let at = (place % width, place / width);
        let is_field = *has_pairs && self.is_field;
        let near = if *has_pairs {
            Near::in_pair(macroblocks, index, at, *width, self.number, is_field)
        } else {
            Near::of(macroblocks, index, at, *width, self.number)
        };
        let (column, row, field) = self.picture.position(place, is_field);
        Ok(Current {
            index,
            column,
            row,
            field,
            near,
            usable: near.usable(|other| self.is_usable(other)),
            macroblock: Macroblock {
                slice: self.number,
                is_field,
                ..Macroblock::NONE
            },
            coded: [0; 3],
        })
    }

    /// Whether a prediction can start from another macroblock of the same slice.
    fn is_usable(&self, other: usize) -> bool {
        // If nothing that comes from other pictures matters, a mistake there doesn't spread.
        !self.slice.picture.is_intra_constrained
            || self.picture.macroblocks[other].coding.is_intra()
    }

    /// A macroblock whose samples are stored as they are (`I_PCM`).
    fn read_samples(&mut self, current: &mut Current) -> Result<(), Error> {
        let bits = match &mut self.source {
            Source::Codes(bits) => bits,
            Source::Arithmetic(all) => all.stop(),
        };
        bits.align(false, "pcm_alignment_zero_bit")?;
        let set = &self.slice.sequence;
        let planes = if self.color_rows.is_some() {
            3
        } else {
            self.alike
        };
        for plane in 0..planes {
            let size = if plane == 0 {
                set.luma_bits
            } else {
                set.chroma_bits
            };
            let (width, height) = self.picture.block(self.plane + plane);
            let canvas = self.picture.canvas(self.plane + plane, current.field);
            let at = current.at(canvas.stride, (width, height));
            for row in canvas.samples[at..].chunks_mut(canvas.stride).take(height) {
                for sample in &mut row[..width] {
                    *sample = S::of(bits.take(size.into())?.cast_signed());
                }
            }
        }
        if let Source::Arithmetic(all) = &mut self.source {
            all.start()?;
        }
        self.has_step = false;
        current.macroblock.coding = Coding::Samples;
        current.macroblock.counts = [[16; 16]; 3];
        current.macroblock.pattern = 0x2F;
        current.macroblock.dc = 0b111;
        Ok(())
    }

    /// A macroblock that is predicted from those around it. `kind` is its `mb_type`, from 0 to 24.
    fn read_predicted(&mut self, current: &mut Current, kind: u8) -> Result<(), Error> {
        let sixteen = kind.checked_sub(1).map(|kind| Mode::of_luma(kind % 4));
        // Those from 5 on have levels of color, but for 13 to 16.
        if self.color_rows.is_none() && matches!(kind, 5..13 | 17..) {
            return Err(Error::Value("mb_type"));
        }
        if sixteen.is_some() {
            current.macroblock.coding = Coding::Whole;
        } else {
            current.macroblock.has_eight =
                self.slice.picture.has_eight && self.read_has_eight(current)?;
            self.read_modes(current)?;
        }
        let color = if self.color_rows.is_some() {
            let mode = self.read_color_mode(current)?;
            current.macroblock.has_color_mode = mode > 0;
            Mode::of_color(mode)
        } else {
            Mode::Mean
        };
        let pattern = match kind {
            0 => self.read_pattern(current)?,
            1..13 => (kind - 1) / 4 * 16,
            _ => (kind - 13) / 4 * 16 + 15,
        };
        let is_lossless = self.read_frequencies(current, pattern, sixteen.is_some())?;
        for plane in 0..self.alike {
            match sixteen {
                Some(mode) => self.make_sixteen(current, plane, mode, is_lossless)?,
                None if current.macroblock.has_eight => {
                    self.make_eights(current, plane, is_lossless)?;
                }
                None => self.make_fours(current, plane, is_lossless)?,
            }
        }
        if self.color_rows.is_some() {
            for plane in 1..3 {
                self.make_color(current, plane, color, is_lossless)?;
            }
        }
        Ok(())
    }

    /// The quantizer and all levels of a macroblock with this pattern. `is_sixteen` is whether luma is predicted as a
    /// whole. Gives whether it is stored without any loss.
    fn read_frequencies(
        &mut self,
        current: &mut Current,
        pattern: u8,
        is_sixteen: bool,
    ) -> Result<bool, Error> {
        current.macroblock.pattern = pattern;
        if pattern > 0 || is_sixteen {
            self.read_quantizer()?;
        } else {
            self.has_step = false;
        }
        current.macroblock.quantizer = self.quantizer.luma;
        let is_lossless = self.slice.sequence.has_lossless && self.quantizer.luma() == 0;
        for plane in 0..self.alike {
            self.read_luma(current, plane, is_sixteen, pattern, is_lossless)?;
        }
        if let Some(rows) = self.color_rows {
            self.read_color(current, rows, pattern.shr(4_u32), is_lossless)?;
        }
        Ok(is_lossless)
    }

    /// Whether the frequencies come in blocks of 8x8.
    fn read_has_eight(&mut self, current: &Current) -> Result<bool, Error> {
        match &mut self.source {
            Source::Codes(bits) => bits.flag(),
            Source::Arithmetic(all) => {
                let near = (current.near).which(&self.picture.macroblocks, |other| other.has_eight);
                Ok(all.has_eight(near.count_ones() as usize))
            }
        }
    }

    /// How color is predicted, if it has fewer samples than luma.
    fn read_color_mode(&mut self, current: &Current) -> Result<u8, Error> {
        match &mut self.source {
            Source::Codes(bits) => bits.small(3, "intra_chroma_pred_mode"),
            Source::Arithmetic(all) => {
                let has_mode = |other: &Macroblock| other.has_color_mode;
                let near = current.near.which(&self.picture.macroblocks, has_mode);
                Ok(all.color_mode(near.count_ones() as usize))
            }
        }
    }

    /// How each block of luma is predicted (sections 8.3.1.1 and 8.3.2.1).
    fn read_modes(&mut self, current: &mut Current) -> Result<(), Error> {
        let (step, size) = if current.macroblock.has_eight {
            (4, 2)
        } else {
            (1, 1)
        };
        for &(x, y) in PLACES.iter().step_by(step) {
            let of = |index: usize, place: usize| self.picture.macroblocks[index].modes[place];
            let own = &current.macroblock.modes;
            let left = match x {
                0 => (current.near.left)
                    .map(|left| left.at(y, 4))
                    .filter(|&(left, _)| self.is_usable(left))
                    .map(|(left, y)| of(left, 4 * y + 3)),
                _ => Some(own[4 * y + x - 1]),
            };
            let above = match y {
                0 => (current.near.above)
                    .filter(|&above| self.is_usable(above))
                    .map(|above| of(above, 12 + x)),
                _ => Some(own[4 * y + x - 4]),
            };
            let expected = match (left, above) {
                (Some(left), Some(above)) => left.min(above),
                _ => Macroblock::MEAN,
            };
            let mode = match &mut self.source {
                Source::Codes(bits) => {
                    let is_expected = bits.flag()?;
                    if is_expected {
                        None
                    } else {
                        Some(bits.byte(3)?)
                    }
                }
                Source::Arithmetic(all) => all.mode(),
            };
            let mode = mode.map_or(expected, |mode| mode + u8::from(mode >= expected));
            for row in current.macroblock.modes[4 * y..].chunks_mut(4).take(size) {
                row[x..x + size].fill(mode);
            }
        }
        Ok(())
    }

    /// Which blocks have frequencies: one bit for each of 8x8 of luma, and above them 1 if color has only DC levels and
    /// 2 if it has all.
    fn read_pattern(&mut self, current: &Current) -> Result<u8, Error> {
        const NAME: &str = "coded_block_pattern";
        let has_color = self.color_rows.is_some();
        let is_intra = current.macroblock.coding.is_intra();
        match &mut self.source {
            Source::Codes(bits) if has_color => {
                let patterns = if is_intra { &PATTERNS } else { &INTER_PATTERNS };
                Ok(patterns[usize::from(bits.small(47, NAME)?)])
            }
            Source::Codes(bits) => {
                let patterns = if is_intra {
                    &GRAY_PATTERNS
                } else {
                    &GRAY_INTER_PATTERNS
                };
                Ok(patterns[usize::from(bits.small(15, NAME)?)])
            }
            Source::Arithmetic(all) => {
                let of = |index: usize| self.picture.macroblocks[index].pattern;
                // Where there is no other macroblock, luma counts as if it had levels, and color as if not.
                let left = current.near.left.map_or(0x0F, |left| {
                    // Those of the second column.
                    let [first, second] = [0, 1].map(|row| {
                        let (index, row) = left.at(row, 2);
                        of(index).shr(2 * row + 1).bitand(1)
                    });
                    of(left.index).bitand(0xF0) + 2 * first + 8 * second
                });
                let above = current.near.above.map_or(0x0F, of);
                let pattern = all.pattern(left, above);
                if has_color {
                    let color = all.color_pattern(left.shr(4_u32), above.shr(4_u32));
                    Ok(pattern + 16 * color)
                } else {
                    Ok(pattern)
                }
            }
        }
    }

    /// How the quantizer differs from that of the macroblock before.
    fn read_quantizer(&mut self) -> Result<(), Error> {
        let most = self.quantizer.most();
        let step = match &mut self.source {
            Source::Codes(bits) => bits.signed_in(-1 - most, most, "mb_qp_delta")?,
            Source::Arithmetic(all) => all.step(self.has_step, most)?,
        };
        self.has_step = step != 0;
        self.quantizer.change(step);
        Ok(())
    }

    /// The quantizer of a plane of color, which is number 1 or 2.
    fn color_quantizer(&self, plane: usize) -> u8 {
        self.quantizer
            .color(self.slice.picture.chroma_offsets[plane - 1])
    }

    /// The levels of luma, or of a plane that is stored like it.
    fn read_luma(
        &mut self,
        current: &mut Current,
        plane: usize,
        is_sixteen: bool,
        pattern: u8,
        is_lossless: bool,
    ) -> Result<(), Error> {
        let quantizer = if plane == 0 {
            self.quantizer.luma()
        } else {
            self.color_quantizer(plane)
        };
        // Macroblocks that depend on other pictures have scales of their own.
        let is_inter = usize::from(!current.macroblock.coding.is_intra());
        let list = self.plane + plane;
        let four = self.scales.four(3 * is_inter + list, quantizer);
        let eight = self.scales.eight(2 * list + is_inter, quantizer);
        if is_sixteen {
            self.read_whole_dc(current, plane)?;
            let mut levels = [0; 16];
            for (place, level) in self.levels.iter() {
                levels[usize::from(self.scan.four[place])] = level;
            }
            if !is_lossless {
                levels = four.luma_dc(levels);
            }
            for (block, (x, y)) in PLACES.into_iter().enumerate() {
                let level = levels[4 * y + x];
                self.frequencies[256 * plane + 16 * block] = level;
                current.coded[plane].bitor_assign(u16::from(level != 0).shl(block));
            }
        }
        // With contexts, the levels of a block of 8x8 come at once. With codes, they are dealt out to four blocks in turn.
        let has_eight = current.macroblock.has_eight;
        let is_once = has_eight && matches!(self.source, Source::Arithmetic(_));
        let (blocks, turns) = if is_once { (4, 1) } else { (1, 4) };
        for (block, (x, y)) in PLACES.into_iter().enumerate().step_by(blocks) {
            if pattern.shr(block / 4).bitand(1) == 0 {
                continue;
            }
            let count = if is_once {
                self.read_eight(current, plane, (x, y))?
            } else {
                self.read_four(current, plane, (x, y), is_sixteen)?
            };
            if count == 0 {
                continue;
            }
            let size = if is_once { 2 } else { 1 };
            let counts = current.macroblock.counts[plane][4 * y..].chunks_mut(4);
            for row in counts.take(size) {
                row[x..x + size].fill(count);
            }
            current.coded[plane].bitor_assign(1_u16.shl(block));
            let frequencies = &mut self.frequencies[256 * plane..][..256];
            if has_eight {
                let frequencies = &mut frequencies[block / 4 * 64..][..64];
                for (place, level) in self.levels.iter() {
                    let to = usize::from(self.scan.eight[turns * place + block % 4]);
                    frequencies[to] = if is_lossless {
                        level
                    } else {
                        eight.level(level, to)
                    };
                }
            } else {
                let first = usize::from(is_sixteen);
                let frequencies = &mut frequencies[16 * block..][..16];
                for (place, level) in self.levels.iter() {
                    let to = usize::from(self.scan.four[place + first]);
                    frequencies[to] = if is_lossless {
                        level
                    } else {
                        four.level(level, to)
                    };
                }
            }
        }
        Ok(())
    }

    /// Reads the DC levels of a macroblock that is predicted as a whole.
    fn read_whole_dc(&mut self, current: &mut Current, plane: usize) -> Result<(), Error> {
        let all = &self.picture.macroblocks;
        let count = match &mut self.source {
            Source::Codes(bits) => {
                let near = current.counts_near(all, plane, (0, 0), (4, 4));
                self.levels.read(bits, mean(near), 16)?
            }
            Source::Arithmetic(source) => {
                let near = current.which_dc(all, plane);
                source.levels(
                    &mut self.levels,
                    &self.residuals.planes[plane].dc,
                    Some(near),
                )?
            }
        };
        (current.macroblock.dc).bitor_assign(u8::from(count > 0).shl(plane));
        Ok(())
    }

    /// Reads the levels of a block of 4x4, and says how many it has. `is_rest` is whether its DC level is not among
    /// them.
    fn read_four(
        &mut self,
        current: &Current,
        plane: usize,
        at: (usize, usize),
        is_rest: bool,
    ) -> Result<u8, Error> {
        let near = current.counts_near(&self.picture.macroblocks, plane, at, (4, 4));
        match &mut self.source {
            Source::Codes(bits) => {
                let most = if is_rest { 15 } else { 16 };
                self.levels.read(bits, mean(near), most)
            }
            Source::Arithmetic(source) => {
                let plane = &self.residuals.planes[plane];
                let kind = if is_rest { &plane.ac } else { &plane.four };
                source.levels(&mut self.levels, kind, Some(current.which(near)))
            }
        }
    }

    /// Reads the levels of a block of 8x8 that come at once, and says how many it has.
    fn read_eight(
        &mut self,
        current: &Current,
        plane: usize,
        (x, y): (usize, usize),
    ) -> Result<u8, Error> {
        let Source::Arithmetic(source) = &mut self.source else {
            return Ok(0);
        };
        // Only in 4:4:4 it can be that there are none.
        let near = (self.alike == 3).then(|| {
            let all = &self.picture.macroblocks;
            let mut near = current.counts_near(all, plane, (x, y), (4, 4));
            // Blocks of another size count as if they had none.
            let is_other = |index: usize| {
                let other = &all[index];
                !other.has_eight && other.coding != Coding::Samples
            };
            let left = current.near.left.map(|left| left.at(y, 4).0);
            if x == 0 && left.is_some_and(is_other) {
                near[0] = Some(0);
            }
            if y == 0 && current.near.above.is_some_and(is_other) {
                near[1] = Some(0);
            }
            current.which(near)
        });
        source.levels(&mut self.levels, &self.residuals.planes[plane].eight, near)
    }

    /// The levels of both planes of color, if they have fewer samples than luma. `pattern` is 1 if there are only DC
    /// levels, and 2 if there are others.
    fn read_color(
        &mut self,
        current: &mut Current,
        rows: usize,
        pattern: u8,
        is_lossless: bool,
    ) -> Result<(), Error> {
        if pattern == 0 {
            return Ok(());
        }
        let is_inter = usize::from(!current.macroblock.coding.is_intra());
        let list = |plane: usize| 3 * is_inter + plane;
        for plane in 1..3 {
            match &mut self.source {
                Source::Codes(bits) => self.levels.read_dc(bits, 2 * rows)?,
                Source::Arithmetic(source) => {
                    let near = current.which_dc(&self.picture.macroblocks, plane);
                    let kind = if rows == 4 {
                        &self.residuals.color_dc_eight
                    } else {
                        &self.residuals.color_dc_four
                    };
                    let count = source.levels(&mut self.levels, kind, Some(near))?;
                    (current.macroblock.dc).bitor_assign(u8::from(count > 0).shl(plane));
                }
            }
            let mut levels = [0; 8];
            for (place, level) in self.levels.iter() {
                levels[if rows == 4 { DC_EIGHT[place] } else { place }] = level;
            }
            let quantizer = self.color_quantizer(plane);
            if is_lossless {
                // They are as they should be.
            } else if rows == 4 {
                levels = self
                    .scales
                    .four(list(plane), quantizer + 3)
                    .chroma_dc_eight(levels);
            } else {
                let [a, b, c, d, ..] = levels;
                let four = self
                    .scales
                    .four(list(plane), quantizer)
                    .chroma_dc_four([a, b, c, d]);
                levels[..4].copy_from_slice(&four);
            }
            for (block, level) in levels.into_iter().take(2 * rows).enumerate() {
                self.frequencies[256 * plane + 16 * block] = level;
                current.coded[plane].bitor_assign(u16::from(level != 0).shl(block));
            }
        }
        if pattern == 1 {
            return Ok(());
        }
        for plane in 1..3 {
            let scale = self.scales.four(list(plane), self.color_quantizer(plane));
            for block in 0..2 * rows {
                let place = (block % 2, block / 2);
                let near = current.counts_near(&self.picture.macroblocks, plane, place, (2, rows));
                let count = match &mut self.source {
                    Source::Codes(bits) => self.levels.read(bits, mean(near), 15)?,
                    Source::Arithmetic(source) => source.levels(
                        &mut self.levels,
                        &self.residuals.color_ac,
                        Some(current.which(near)),
                    )?,
                };
                current.macroblock.counts[plane][block] = count;
                let frequencies = &mut self.frequencies[256 * plane + 16 * block..][..16];
                for (place, level) in self.levels.iter() {
                    let to = usize::from(self.scan.four[place + 1]);
                    frequencies[to] = if is_lossless {
                        level
                    } else {
                        scale.level(level, to)
                    };
                }
                current.coded[plane].bitor_assign(u16::from(count > 0).shl(block));
            }
        }
        Ok(())
    }

    /// Makes the samples of a plane from 16 blocks that are predicted one by one.
    fn make_fours(
        &mut self,
        current: &Current,
        plane: usize,
        is_lossless: bool,
    ) -> Result<(), Error> {
        let mut canvas = self.picture.canvas(self.plane + plane, current.field);
        let start = current.at(canvas.stride, (16, 16));
        let blocks = self.frequencies[256 * plane..].as_chunks_mut::<16>().0;
        for (block, (&(x, y), frequencies)) in PLACES.iter().zip(blocks).enumerate() {
            let at = start + 4 * y * canvas.stride + 4 * x;
            let mode = current.macroblock.modes[4 * y + x];
            canvas.predict::<4>(at, mode, current.usable.sides_of_four(x, y))?;
            if current.coded[plane].shr(block).bitand(1) == 1 {
                let along = is_lossless.then(|| Along::of_small(mode));
                canvas.add::<4>(at, &taken(frequencies, along, 4));
            }
        }
        Ok(())
    }

    /// The same from 4 blocks.
    fn make_eights(
        &mut self,
        current: &Current,
        plane: usize,
        is_lossless: bool,
    ) -> Result<(), Error> {
        let mut canvas = self.picture.canvas(self.plane + plane, current.field);
        let start = current.at(canvas.stride, (16, 16));
        let blocks = self.frequencies[256 * plane..].as_chunks_mut::<64>().0;
        for (block, frequencies) in blocks.iter_mut().take(4).enumerate() {
            let (x, y) = (block % 2, block / 2);
            let at = start + 8 * y * canvas.stride + 8 * x;
            let mode = current.macroblock.modes[8 * y + 2 * x];
            canvas.predict::<8>(at, mode, current.usable.sides_of_eight(x, y))?;
            if current.coded[plane].shr(4 * block).bitand(15) != 0 {
                let along = is_lossless.then(|| Along::of_small(mode));
                canvas.add::<8>(at, &taken(frequencies, along, 8));
            }
        }
        Ok(())
    }

    /// The same from one block that is predicted as a whole.
    fn make_sixteen(
        &mut self,
        current: &Current,
        plane: usize,
        mode: Mode,
        is_lossless: bool,
    ) -> Result<(), Error> {
        let mut canvas = self.picture.canvas(self.plane + plane, current.field);
        let at = current.at(canvas.stride, (16, 16));
        canvas.predict_sixteen(at, mode, current.usable.sides())?;
        let blocks = self.frequencies[256 * plane..].as_chunks_mut::<16>().0;
        let coded = current.coded[plane];
        if is_lossless {
            add_whole::<S, 16>(&mut canvas, at, &PLACES, blocks, Along::of(mode));
        } else {
            add_blocks(&mut canvas, at, &PLACES, blocks, coded, None);
        }
        Ok(())
    }

    /// The same for a plane of color that has fewer samples than luma.
    fn make_color(
        &mut self,
        current: &Current,
        plane: usize,
        mode: Mode,
        is_lossless: bool,
    ) -> Result<(), Error> {
        let (width, height) = self.picture.block(plane);
        let mut canvas = self.picture.canvas(plane, current.field);
        let at = current.at(canvas.stride, (width, height));
        canvas.predict_color(
            at,
            mode,
            height,
            current.usable.sides(),
            current.usable.left,
        )?;
        let blocks = self.frequencies[256 * plane..].as_chunks_mut::<16>().0;
        let places = &COLOR_PLACES[..height / 2];
        let coded = current.coded[plane];
        if is_lossless {
            add_whole::<S, 8>(&mut canvas, at, places, blocks, Along::of(mode));
        } else {
            add_blocks(&mut canvas, at, places, blocks, coded, None);
        }
        Ok(())
    }
}

impl Current {
    /// Where its first sample is in a plane in which macroblocks have this many columns and rows.
    fn at(&self, stride: usize, (width, height): (usize, usize)) -> usize {
        self.row * height * stride + self.column * width
    }

    /// How many levels the blocks of 4x4 on the left of one and above it have, if they are in the same slice.
    /// `columns` and `rows` say how many blocks a macroblock has in this plane.
    fn counts_near(
        &self,
        all: &[Macroblock],
        plane: usize,
        (x, y): (usize, usize),
        (columns, rows): (usize, usize),
    ) -> [Option<u8>; 2] {
        let own = &self.macroblock.counts[plane];
        let left = match x {
            0 => (self.near.left).map(|left| {
                let (left, y) = left.at(y, rows);
                all[left].counts[plane][columns * y + columns - 1]
            }),
            _ => Some(own[columns * y + x - 1]),
        };
        let above = match y {
            0 => (self.near.above).map(|above| all[above].counts[plane][columns * (rows - 1) + x]),
            _ => Some(own[columns * (y - 1) + x]),
        };
        [left, above]
    }

    /// Which of the macroblocks on the left (1) and above (2) have DC levels apart from the others in this plane.
    fn which_dc(&self, all: &[Macroblock], plane: usize) -> usize {
        let of = |index: usize| all[index].dc.shr(plane).bitand(1);
        self.which([
            self.near.left.map(|left| of(left.index)),
            self.near.above.map(of),
        ])
    }

    /// Which of the blocks on the left (1) and above (2) have levels. Those that are not there count as if they had
    /// some, unless this macroblock depends on other pictures (section 9.3.3.1.1.9).
    fn which(&self, [left, above]: [Option<u8>; 2]) -> usize {
        let has_some =
            |count: Option<u8>| count.map_or(self.macroblock.coding.is_intra(), |count| count > 0);
        usize::from(has_some(left)) + 2 * usize::from(has_some(above))
    }
}

/// How many levels are to be expected in a block, from those on the left and above (`nC` in section 9.2.1).
pub(crate) fn mean(near: [Option<u8>; 2]) -> u8 {
    match near {
        [Some(left), Some(above)] => (left + above).div_ceil(2),
        [Some(count), None] | [None, Some(count)] => count,
        [None, None] => 0,
    }
}

/// Without any loss, and with one of two ways to predict, each sample is stored as the difference to the one before it,
/// and not to what was predicted (section 8.5.15).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Along {
    /// To the one above it.
    Columns,

    /// To the one on the left.
    Rows,

    /// To what was predicted.
    Neither,
}

impl Along {
    /// For a block of 4x4 or 8x8 with this mode.
    const fn of_small(mode: u8) -> Self {
        match mode {
            0 => Self::Columns,
            1 => Self::Rows,
            _ => Self::Neither,
        }
    }

    /// For a whole macroblock with this one.
    const fn of(mode: Mode) -> Self {
        match mode {
            Mode::Vertical => Self::Columns,
            Mode::Horizontal => Self::Rows,
            _ => Self::Neither,
        }
    }

    /// Makes the differences to what was predicted from those that are stored, in a block with rows of `width`.
    fn sum(self, all: &mut [i32], width: usize) {
        match self {
            Self::Columns => {
                for index in width..all.len() {
                    all[index] += all[index - width];
                }
            }
            Self::Rows => {
                for row in all.chunks_mut(width) {
                    for x in 1..width {
                        row[x] += row[x - 1];
                    }
                }
            }
            Self::Neither => {}
        }
    }
}

/// The differences to what was predicted, for a block with rows of `width`, whose frequencies become 0. Without any
/// loss (`along`), they are no frequencies, but such differences already.
fn taken<const LEN: usize>(
    frequencies: &mut [i32; LEN],
    along: Option<Along>,
    width: usize,
) -> [i32; LEN]
where
    [i32; LEN]: Transform,
{
    let mut all = mem::replace(frequencies, [0; LEN]);
    if let Some(along) = along {
        along.sum(&mut all, width);
        all
    } else {
        all.back()
    }
}

/// Transforms blocks and adds them to a macroblock whose first sample is `at`. Each has its own place there. `along` is
/// for those without any loss.
fn add_blocks<S: Pixel>(
    canvas: &mut Canvas<'_, S>,
    at: usize,
    places: &[(usize, usize)],
    blocks: &mut [[i32; 16]],
    coded: u16,
    along: Option<Along>,
) {
    for (block, (&(x, y), frequencies)) in places.iter().zip(blocks).enumerate() {
        if coded.shr(block).bitand(1) == 1 {
            let at = at + 4 * y * canvas.stride + 4 * x;
            canvas.add::<4>(at, &taken(frequencies, along, 4));
        }
    }
}

/// Adds blocks without any loss, which belong together, to a macroblock that is WIDTH samples wide.
fn add_whole<S: Pixel, const WIDTH: usize>(
    canvas: &mut Canvas<'_, S>,
    at: usize,
    places: &[(usize, usize)],
    blocks: &mut [[i32; 16]],
    along: Along,
) {
    let mut all = [0; 256];
    for (&(x, y), block) in places.iter().zip(blocks) {
        let rows = all[4 * y * WIDTH..].chunks_mut(WIDTH);
        for (row, block) in rows.zip(block.as_chunks::<4>().0) {
            row[4 * x..][..4].copy_from_slice(block);
        }
        *block = [0; 16];
    }
    let all = &mut all[..16 * places.len()];
    along.sum(all, WIDTH);
    canvas.add::<WIDTH>(at, all);
}
