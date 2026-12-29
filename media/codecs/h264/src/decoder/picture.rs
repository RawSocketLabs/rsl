//! A picture while it is decoded.

use alloc::vec::Vec;

use media_picture::{Frame, Layout, Picture};

use crate::decoder::canvas::{Canvas, Pixel};
use crate::decoder::motion::{Motion, Origins};
use crate::{Deblocking, Error, Interlacing, Slice, Structure};

/// A picture while it is decoded, which can be one field of a frame.
pub(crate) struct Building<S> {
    pub(crate) frame: Frame<S>,

    /// Which field it is: 0 for the top one and 1 for the bottom one. Nothing if it is a frame.
    pub(crate) field: Option<usize>,

    /// Whether the other field is in the frame already.
    is_second: bool,

    /// Whether two macroblocks above each other are a pair, which can have its rows in turn, those of the top field in the
    /// first one and those of the bottom field in the second one (MBAFF).
    pub(crate) has_pairs: bool,

    /// What is known about each macroblock, one row after the other. If the planes are stored separately, there are as
    /// many for each of them, one plane after the other.
    pub(crate) macroblocks: Vec<Macroblock>,

    /// Where the blocks of each macroblock come from, in the same order, for each of the two lists of a slice. Empty as
    /// long as no slice has such a list.
    pub(crate) motion: [Vec<Motion>; 2],

    /// The slices that it has so far.
    pub(crate) slices: Vec<Settings>,

    /// How many macroblocks a row has.
    pub(crate) width: usize,

    /// How many macroblocks the picture has.
    pub(crate) size: usize,

    /// How many of `macroblocks` are still to come.
    pub(crate) left: usize,

    /// Whether anything in it comes from a picture that is damaged.
    pub(crate) is_damaged: bool,
}

/// What the macroblocks after it, and the smoothing of its edges, need to know about a macroblock.
#[derive(Clone, Copy)]
pub(crate) struct Macroblock {
    /// The number of its slice, from 1 on, or 0 if it was not decoded yet.
    pub(crate) slice: u32,

    /// Whether it has the rows of one field, in a picture that also can have others ([`Building::has_pairs`]).
    pub(crate) is_field: bool,

    pub(crate) coding: Coding,

    /// How many levels each block of 4x4 has, for each plane, one row of blocks after the other. Those of color have
    /// two blocks in a row, or four in 4:4:4. A block of 8x8 can count as a whole for all that are in it.
    pub(crate) counts: [[u8; 16]; 3],

    /// How each block of 4x4 of luma is predicted, one row after the other. Those of larger blocks count for all that
    /// are in them.
    pub(crate) modes: [u8; 16],

    /// The quantizer that says how much its edges are smoothed.
    pub(crate) quantizer: i8,

    /// Whether its frequencies come in blocks of 8x8.
    pub(crate) has_eight: bool,

    /// Which blocks have levels: one bit for each of 8x8 of luma, and above them 1 if color has only DC levels and 2
    /// if it has all (`CodedBlockPatternLuma` and `CodedBlockPatternChroma`).
    pub(crate) pattern: u8,

    /// One bit for each plane whose DC levels are apart from the others and not all 0.
    pub(crate) dc: u8,

    /// Whether color is predicted in another way than as the mean of what is around it.
    pub(crate) has_color_mode: bool,

    /// Which blocks of 4x4 of luma have any levels, or are in a block of 8x8 that has: one bit for each, one row after
    /// the other. Only known if it depends on other pictures.
    pub(crate) coded: u16,

    /// How much the vectors of the four blocks on the right and of the four at the bottom differ from those that were
    /// expected, across and down and without their signs, for each list. Whatever is over 255 counts as 255.
    pub(crate) changes: [[[[u8; 2]; 4]; 2]; 2],

    /// Which blocks of 8x8 come from a place that is not stored but found out: one bit for each.
    pub(crate) direct: u8,
}

/// How the samples of a macroblock are stored.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Coding {
    /// Each block of luma is predicted on its own (`I_NxN`).
    Blocks,

    /// Luma is predicted as a whole (`Intra_16x16`).
    Whole,

    /// As they are (`I_PCM`).
    Samples,

    /// All of it comes from other pictures.
    Inter,

    /// The same, and where from is not stored (`B_Direct_16x16`).
    Direct,

    /// The same, and nothing about it is stored (`P_Skip` and `B_Skip`).
    Skipped,
}

impl Coding {
    /// Whether it doesn't depend on other pictures.
    pub(crate) const fn is_intra(self) -> bool {
        matches!(self, Self::Blocks | Self::Whole | Self::Samples)
    }
}

/// What the smoothing of edges needs to know about a slice.
#[derive(Clone, Copy)]
pub(crate) struct Settings {
    pub(crate) deblocking: Deblocking,

    /// [`PictureSet::chroma_offsets`](crate::PictureSet::chroma_offsets).
    pub(crate) chroma_offsets: [i8; 2],
}

impl Macroblock {
    /// The mode in which a block is the mean of what is around it, which is also what the blocks next to one without
    /// such a mode take instead.
    pub(crate) const MEAN: u8 = 2;

    /// One that was not decoded.
    pub(crate) const NONE: Self = Self {
        slice: 0,
        is_field: false,
        coding: Coding::Blocks,
        counts: [[0; 16]; 3],
        modes: [Self::MEAN; 16],
        quantizer: 0,
        has_eight: false,
        pattern: 0,
        dc: 0,
        has_color_mode: false,
        coded: 0,
        changes: [[[[0; 2]; 4]; 2]; 2],
        direct: 0,
    };
}

impl From<&Slice> for Settings {
    fn from(slice: &Slice) -> Self {
        Self {
            deblocking: slice.deblocking,
            chroma_offsets: slice.picture.chroma_offsets,
        }
    }
}

impl<S: Pixel> Building<S> {
    /// The picture that this slice belongs to, of which nothing is there yet. If it is a field, `half` is the frame with
    /// the other one, if that is there. Its samples may take up to `most` bytes.
    pub(crate) fn new(slice: &Slice, half: Option<&Picture>, most: u64) -> Result<Self, Error> {
        let set = &slice.sequence;
        let mut frame = Frame::new(set.format(), set.hidden, most)?;
        let half = half.and_then(S::frame);
        if let Some(half) = half {
            for plane in 0..frame.format().layout.planes() {
                let samples = frame.stored_mut(plane).into_samples();
                samples.copy_from_slice(half.stored(plane).samples());
            }
        }
        let field = slice.structure.field();
        let rows = set.height / if field.is_some() { 2 } else { 1 };
        let size = (set.width * rows) as usize;
        let all = if set.has_separate_planes {
            3 * size
        } else {
            size
        };
        let is_frame = slice.structure == Structure::Frame;
        let mut macroblocks = Vec::new();
        macroblocks
            .try_reserve_exact(all)
            .map_err(|_| Error::Memory)?;
        macroblocks.resize(all, Macroblock::NONE);
        Ok(Self {
            frame,
            field,
            is_second: half.is_some(),
            has_pairs: is_frame && set.interlacing == Interlacing::Macroblocks,
            macroblocks,
            motion: [Vec::new(), Vec::new()],
            slices: Vec::new(),
            width: set.width as usize,
            size,
            left: all,
            is_damaged: false,
        })
    }

    /// Makes room to note where macroblocks come from, in the first so many lists.
    pub(crate) fn expect_motion(&mut self, lists: usize) -> Result<(), Error> {
        for motion in self.motion.iter_mut().take(lists) {
            let more = self.macroblocks.len() - motion.len();
            (motion.try_reserve_exact(more)).map_err(|_| Error::Memory)?;
            motion.resize(self.macroblocks.len(), Motion::NONE);
        }
        Ok(())
    }

    /// The place of a macroblock by its address, in which the two of a pair come after each other. Places count row by row.
    pub(crate) const fn place(&self, address: usize) -> usize {
        if self.has_pairs {
            let pair = address / 2;
            let row = 2 * (pair / self.width) + address % 2;
            row * self.width + pair % self.width
        } else {
            address
        }
    }

    /// The column and the row of a macroblock at this place, and the field whose rows count, if not all of them do.
    pub(crate) const fn position(
        &self,
        place: usize,
        is_field: bool,
    ) -> (usize, usize, Option<usize>) {
        let (column, row) = (place % self.width, place / self.width);
        if is_field {
            (column, row / 2, Some(row % 2))
        } else {
            (column, row, self.field)
        }
    }

    /// The samples of a plane. Those of a field are every second row of the frame.
    pub(crate) fn canvas(&mut self, plane: usize, field: Option<usize>) -> Canvas<'_, S> {
        let bits = self.frame.format().bits(plane);
        let plane = self.frame.stored_mut(plane);
        let stride = plane.stride();
        let (first, step) = field.map_or((0, 1), |field| (field, 2));
        Canvas {
            samples: &mut plane.into_samples()[first * stride..],
            stride: step * stride,
            most: (1 << bits) - 1,
        }
    }

    /// How large a macroblock is in a plane.
    pub(crate) fn block(&self, plane: usize) -> (usize, usize) {
        let (across, down) = self.frame.format().layout.step(plane);
        (16 / across as usize, 16 / down as usize)
    }

    /// Smooths the edges of blocks, and makes everything gray that was not decoded. Also gives where each macroblock
    /// came from.
    pub(crate) fn finish(mut self) -> (Picture, Origins) {
        let planes = self.frame.format().layout.planes();
        let is_separate = self.macroblocks.len() > self.size;
        let has_any = self.left < self.macroblocks.len();
        if has_any && is_separate {
            for plane in 0..planes {
                self.smooth(plane..plane + 1, plane * self.size);
            }
        } else if has_any {
            self.smooth(0..planes, 0);
        }
        if self.left > 0 {
            for plane in 0..planes {
                let layer = if is_separate { plane } else { 0 };
                self.fill_missing(plane, layer * self.size);
            }
        }
        if !self.is_second {
            self.fill_other();
        }
        let is_field = self.macroblocks.iter().map(|one| one.is_field);
        let fields = if self.has_pairs {
            is_field.collect()
        } else {
            Vec::new()
        };
        (self.frame.into(), Origins::new(self.motion, fields))
    }

    /// Repeats each row of a field in place of the other one, which may never come.
    fn fill_other(&mut self) {
        let Some(field) = self.field else {
            return;
        };
        for plane in 0..self.frame.format().layout.planes() {
            let plane = self.frame.stored_mut(plane);
            let stride = plane.stride();
            for rows in plane.into_samples().chunks_mut(2 * stride) {
                let (top, bottom) = rows.split_at_mut(stride.min(rows.len()));
                let (from, to) = if field == 0 {
                    (top, bottom)
                } else {
                    (bottom, top)
                };
                let len = from.len().min(to.len());
                to[..len].copy_from_slice(&from[..len]);
            }
        }
    }

    /// Makes the macroblocks of a plane gray that were not decoded. The first one is number `first`.
    fn fill_missing(&mut self, plane: usize, first: usize) {
        let (width, height) = self.block(plane);
        for index in 0..self.size {
            if self.macroblocks[first + index].slice == 0 {
                // Of a pair, only the second one can be missing alone.
                let before = index.checked_sub(self.width).map(|index| first + index);
                let is_second = self.has_pairs && index / self.width % 2 == 1;
                let is_field =
                    is_second && before.is_some_and(|before| self.macroblocks[before].is_field);
                let (column, row, field) = self.position(index, is_field);
                self.macroblocks[first + index].is_field = is_field;
                let mut canvas = self.canvas(plane, field);
                let at = row * height * canvas.stride + column * width;
                canvas.fill(at, width, height, canvas.middle());
            }
        }
    }

    /// Whether the planes of color have fewer samples, for which there are other rules than for luma.
    pub(crate) fn has_small_color(&self) -> bool {
        matches!(self.frame.format().layout, Layout::Yuv420 | Layout::Yuv422)
    }
}
