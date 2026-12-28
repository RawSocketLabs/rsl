//! Reads the macroblocks of a slice and makes samples from them (sections 7.3.5, 8.3 and 8.5).

use alloc::boxed::Box;
use alloc::sync::Arc;
use core::mem;
use core::ops::{BitAnd, BitOrAssign, Shl, Shr};

use media_picture::Layout;

use crate::bits::Bits;
use crate::decoder::arithmetic::Arithmetic;
use crate::decoder::canvas::{Canvas, Pixel};
use crate::decoder::contexts::{COLOR_AC, COLOR_DC_EIGHT, COLOR_DC_FOUR, Contexts, PLANES};
use crate::decoder::levels::Levels;
use crate::decoder::picture::{Building, Coding, Macroblock, Settings};
use crate::decoder::predict::{Mode, Sides};
use crate::decoder::quantizer::Quantizer;
use crate::decoder::transform::{Scales, Transform, ZIGZAG_EIGHT, ZIGZAG_FOUR};
use crate::{Entropy, Error, PictureSet, Slice};

/// Where each block of 4x4 is in a macroblock, in the order in which they are stored: its column and its row.
const PLACES: [(usize, usize); 16] = [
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

/// `coded_block_pattern` for each number that stands for it, without references (table 9-4 a).
const PATTERNS: [u8; 48] = [
    47, 31, 15, 0, 23, 27, 29, 30, 7, 11, 13, 14, 39, 43, 45, 46, 16, 3, 5, 10, 12, 19, 21,
    26, //
    28, 35, 37, 42, 44, 1, 2, 4, 8, 17, 18, 20, 24, 6, 9, 22, 25, 32, 33, 34, 36, 40, 38, 41,
];

/// The same in gray and 4:4:4 (table 9-4 b).
const GRAY_PATTERNS: [u8; 16] = [15, 0, 7, 11, 13, 14, 3, 5, 10, 12, 1, 2, 4, 8, 6, 9];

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
    slice: &'a Slice,

    /// Counts the slices of the picture from 1 on.
    number: u32,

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

/// Which macroblocks next to one are in the same slice, and how far before it they are.
#[derive(Clone, Copy)]
struct Near {
    left: Option<usize>,
    above: Option<usize>,

    /// Whether there is one above on the left.
    corner: bool,

    /// Whether there is one above on the right.
    right: bool,
}

/// Where a macroblock is, and what is known about it.
struct Current {
    /// Its number among [`Building::macroblocks`].
    index: usize,

    /// The column of macroblocks that it is in.
    column: usize,

    /// The row of macroblocks that it is in.
    row: usize,

    near: Near,

    macroblock: Macroblock,

    /// Which blocks of 4x4 of each plane have any frequencies, one bit for each in the order in which they are stored.
    coded: [u16; 3],
}

impl<S: Pixel> Building<S> {
    /// Decodes the macroblocks of a slice. Those before the one with an error are kept.
    pub(crate) fn decode(
        &mut self,
        slice: &Slice,
        bits: Bits<'_>,
        tools: &mut Tools,
    ) -> Result<(), Error> {
        let (frequencies, contexts, scales) = tools.with(&slice.picture);
        let set = &slice.sequence;
        let sample_bits = set.luma_bits.max(set.chroma_bits);
        let source = match slice.picture.entropy {
            Entropy::Cavlc => Source::Codes(bits),
            Entropy::Cabac => {
                let quantizer = slice.quantizer;
                Source::Arithmetic(Arithmetic::new(bits, contexts, quantizer, sample_bits)?)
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
        let mut reader = Reader {
            source,
            frequencies,
            scales,
            levels: Levels::new(sample_bits),
            slice,
            number,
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
        loop {
            self.read_macroblock(address)?;
            address += 1;
            match &mut self.source {
                Source::Codes(bits) => {
                    if !bits.is_more() {
                        return Ok(());
                    }
                }
                Source::Arithmetic(all) => {
                    if all.ends() {
                        return all.stop().finish_after();
                    }
                }
            }
        }
    }

    /// The macroblock with this number, which must not be there yet.
    fn read_macroblock(&mut self, address: usize) -> Result<(), Error> {
        let mut current = self.start(address)?;
        let kind = match &mut self.source {
            Source::Codes(bits) => bits.small(25, "mb_type")?,
            Source::Arithmetic(all) => {
                let is_whole = |other: &Macroblock| other.coding != Coding::Blocks;
                let near = current.near.which(&self.picture.macroblocks, is_whole);
                all.kind(near.count_ones() as usize)
            }
        };
        if kind == 25 {
            self.read_samples(&mut current)?;
        } else {
            self.read_predicted(&mut current, kind)?;
        }
        if let Source::Arithmetic(all) = &self.source {
            all.check()?;
        }
        self.picture.macroblocks[current.index] = current.macroblock;
        self.picture.left -= 1;
        Ok(())
    }

    /// Finds out where a macroblock is, and what is next to it.
    fn start(&self, address: usize) -> Result<Current, Error> {
        let Building {
            macroblocks,
            width,
            size,
            ..
        } = &*self.picture;
        let index = self.plane * size + address;
        if address >= *size || macroblocks[index].slice != 0 {
            return Err(Error::Value("macroblock address"));
        }
        let (column, row) = (address % width, address / width);
        let near = |is_there: bool, distance: usize| {
            let other = is_there.then(|| index - distance)?;
            (macroblocks[other].slice == self.number).then_some(other)
        };
        Ok(Current {
            index,
            column,
            row,
            near: Near {
                left: near(column > 0, 1),
                above: near(row > 0, *width),
                corner: near(column > 0 && row > 0, width + 1).is_some(),
                right: near(column + 1 < *width && row > 0, width - 1).is_some(),
            },
            macroblock: Macroblock {
                slice: self.number,
                ..Macroblock::NONE
            },
            coded: [0; 3],
        })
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
            let canvas = self.picture.canvas(self.plane + plane);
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
        current.macroblock.pattern = pattern;
        if pattern > 0 || sixteen.is_some() {
            self.read_quantizer()?;
        } else {
            self.has_step = false;
        }
        current.macroblock.quantizer = self.quantizer.luma;
        let is_lossless = self.slice.sequence.has_lossless && self.quantizer.luma() == 0;
        for plane in 0..self.alike {
            let quantizer = if plane == 0 {
                self.quantizer.luma()
            } else {
                self.color_quantizer(plane)
            };
            self.read_luma(
                current,
                plane,
                sixteen.is_some(),
                pattern,
                quantizer,
                is_lossless,
            )?;
        }
        if let Some(rows) = self.color_rows {
            self.read_color(current, rows, pattern.shr(4_u32), is_lossless)?;
        }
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
                0 => current.near.left.map(|left| of(left, 4 * y + 3)),
                _ => Some(own[4 * y + x - 1]),
            };
            let above = match y {
                0 => current.near.above.map(|above| of(above, 12 + x)),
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
        match &mut self.source {
            Source::Codes(bits) if has_color => Ok(PATTERNS[usize::from(bits.small(47, NAME)?)]),
            Source::Codes(bits) => Ok(GRAY_PATTERNS[usize::from(bits.small(15, NAME)?)]),
            Source::Arithmetic(all) => {
                let of = |index: usize| self.picture.macroblocks[index].pattern;
                // Where there is no other macroblock, luma counts as if it had levels, and color as if not.
                let left = current.near.left.map_or(0x0F, of);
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
        quantizer: u8,
        is_lossless: bool,
    ) -> Result<(), Error> {
        let four = self.scales.four(self.plane + plane, quantizer);
        let eight = self.scales.eight(2 * (self.plane + plane), quantizer);
        if is_sixteen {
            self.read_whole_dc(current, plane)?;
            let mut levels = [0; 16];
            for (place, level) in self.levels.iter() {
                levels[usize::from(ZIGZAG_FOUR[place])] = level;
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
                    let to = usize::from(ZIGZAG_EIGHT[turns * place + block % 4]);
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
                    let to = usize::from(ZIGZAG_FOUR[place + first]);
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
                source.levels(&mut self.levels, &PLANES[plane].dc, Some(near))?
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
                let plane = &PLANES[plane];
                let kind = if is_rest { &plane.ac } else { &plane.four };
                source.levels(&mut self.levels, kind, Some(which(near)))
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
            if x == 0 && current.near.left.is_some_and(is_other) {
                near[0] = Some(0);
            }
            if y == 0 && current.near.above.is_some_and(is_other) {
                near[1] = Some(0);
            }
            which(near)
        });
        source.levels(&mut self.levels, &PLANES[plane].eight, near)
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
        for plane in 1..3 {
            match &mut self.source {
                Source::Codes(bits) => self.levels.read_dc(bits, 2 * rows)?,
                Source::Arithmetic(source) => {
                    let near = current.which_dc(&self.picture.macroblocks, plane);
                    let kind = if rows == 4 {
                        &COLOR_DC_EIGHT
                    } else {
                        &COLOR_DC_FOUR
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
                    .four(plane, quantizer + 3)
                    .chroma_dc_eight(levels);
            } else {
                let [a, b, c, d, ..] = levels;
                let four = self
                    .scales
                    .four(plane, quantizer)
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
            let scale = self.scales.four(plane, self.color_quantizer(plane));
            for block in 0..2 * rows {
                let place = (block % 2, block / 2);
                let near = current.counts_near(&self.picture.macroblocks, plane, place, (2, rows));
                let count = match &mut self.source {
                    Source::Codes(bits) => self.levels.read(bits, mean(near), 15)?,
                    Source::Arithmetic(source) => {
                        source.levels(&mut self.levels, &COLOR_AC, Some(which(near)))?
                    }
                };
                current.macroblock.counts[plane][block] = count;
                let frequencies = &mut self.frequencies[256 * plane + 16 * block..][..16];
                for (place, level) in self.levels.iter() {
                    let to = usize::from(ZIGZAG_FOUR[place + 1]);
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
        let mut canvas = self.picture.canvas(self.plane + plane);
        let start = current.at(canvas.stride, (16, 16));
        let blocks = self.frequencies[256 * plane..].as_chunks_mut::<16>().0;
        for (block, (&(x, y), frequencies)) in PLACES.iter().zip(blocks).enumerate() {
            let at = start + 4 * y * canvas.stride + 4 * x;
            let mode = current.macroblock.modes[4 * y + x];
            canvas.predict::<4>(at, mode, current.near.sides_of_four(x, y))?;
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
        let mut canvas = self.picture.canvas(self.plane + plane);
        let start = current.at(canvas.stride, (16, 16));
        let blocks = self.frequencies[256 * plane..].as_chunks_mut::<64>().0;
        for (block, frequencies) in blocks.iter_mut().take(4).enumerate() {
            let (x, y) = (block % 2, block / 2);
            let at = start + 8 * y * canvas.stride + 8 * x;
            let mode = current.macroblock.modes[8 * y + 2 * x];
            canvas.predict::<8>(at, mode, current.near.sides_of_eight(x, y))?;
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
        let mut canvas = self.picture.canvas(self.plane + plane);
        let at = current.at(canvas.stride, (16, 16));
        canvas.predict_sixteen(at, mode, current.near.sides())?;
        let blocks = self.frequencies[256 * plane..].as_chunks_mut::<16>().0;
        let coded = current.coded[plane];
        if is_lossless {
            add_whole::<S, 16>(&mut canvas, at, &PLACES, blocks, Along::of(mode));
        } else {
            add_blocks(&mut canvas, at, &PLACES, blocks, coded);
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
        let mut canvas = self.picture.canvas(plane);
        let at = current.at(canvas.stride, (width, height));
        canvas.predict_color(at, mode, height, current.near.sides())?;
        let blocks = self.frequencies[256 * plane..].as_chunks_mut::<16>().0;
        let places = &COLOR_PLACES[..height / 2];
        let coded = current.coded[plane];
        if is_lossless {
            add_whole::<S, 8>(&mut canvas, at, places, blocks, Along::of(mode));
        } else {
            add_blocks(&mut canvas, at, places, blocks, coded);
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
            0 => (self.near.left).map(|left| all[left].counts[plane][columns * y + columns - 1]),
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
        which([self.near.left.map(of), self.near.above.map(of)])
    }
}

/// How many levels are to be expected in a block, from those on the left and above (`nC` in section 9.2.1).
fn mean(near: [Option<u8>; 2]) -> u8 {
    match near {
        [Some(left), Some(above)] => (left + above).div_ceil(2),
        [Some(count), None] | [None, Some(count)] => count,
        [None, None] => 0,
    }
}

/// Which of the blocks on the left (1) and above (2) have levels. Those that are not there count as if they had some
/// (section 9.3.3.1.1.9).
fn which([left, above]: [Option<u8>; 2]) -> usize {
    usize::from(left != Some(0)) + 2 * usize::from(above != Some(0))
}

impl Near {
    /// Of which of the macroblocks on the left (1) and above (2) something is true.
    fn which(&self, all: &[Macroblock], is_so: impl Fn(&Macroblock) -> bool) -> u8 {
        let of = |index: Option<usize>| u8::from(index.is_some_and(|index| is_so(&all[index])));
        of(self.left) + 2 * of(self.above)
    }

    /// What is around the whole macroblock.
    const fn sides(&self) -> Sides {
        Sides {
            left: self.left.is_some(),
            above: self.above.is_some(),
            corner: self.corner,
            right: self.right,
        }
    }

    /// What is around a block of 4x4 in this column and row, by the time that it is predicted.
    const fn sides_of_four(&self, x: usize, y: usize) -> Sides {
        let right = match (x, y) {
            (3, 0) => self.right,
            (_, 0) => self.above.is_some(),
            // Those come later.
            (3, _) | (1, 1 | 3) => false,
            _ => true,
        };
        self.sides_of(x, y, right)
    }

    /// The same for a block of 8x8.
    const fn sides_of_eight(&self, x: usize, y: usize) -> Sides {
        let right = match (x, y) {
            (0, 0) => self.above.is_some(),
            (1, 0) => self.right,
            _ => x == 0,
        };
        self.sides_of(x, y, right)
    }

    const fn sides_of(&self, x: usize, y: usize, right: bool) -> Sides {
        Sides {
            left: x > 0 || self.left.is_some(),
            above: y > 0 || self.above.is_some(),
            corner: match (x, y) {
                (0, 0) => self.corner,
                (0, _) => self.left.is_some(),
                (_, 0) => self.above.is_some(),
                _ => true,
            },
            right,
        }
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

/// Transforms blocks and adds them to a macroblock whose first sample is `at`. Each has its own place there.
fn add_blocks<S: Pixel>(
    canvas: &mut Canvas<'_, S>,
    at: usize,
    places: &[(usize, usize)],
    blocks: &mut [[i32; 16]],
    coded: u16,
) {
    for (block, (&(x, y), frequencies)) in places.iter().zip(blocks).enumerate() {
        if coded.shr(block).bitand(1) == 1 {
            let at = at + 4 * y * canvas.stride + 4 * x;
            canvas.add::<4>(at, &taken(frequencies, None, 4));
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
