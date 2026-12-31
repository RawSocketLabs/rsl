//! Reads the values that transforms are made of (sections 5.11.39 and 8.3.2).

use alloc::vec;
use alloc::vec::Vec;
use core::array;
use core::iter;
use core::ops::{BitAnd, BitOr, Range, Shl, Shr};

use crate::Error;
use crate::tile::block::{Block, Filter};
use crate::tile::cdfs::{Cdf, Cdfs, Coefficients};
use crate::tile::size::TransformSize;
use crate::tile::symbols::Symbols;
use crate::tile::transform::{Choice, Direction, TransformKind};

/// The most values that a transform has across or down, as larger ones are only coded for the lowest frequencies.
const MOST_SIDE: usize = 32;

/// How many rows and columns of zeros come after the values, so that the contexts of the last ones can be found like
/// those of all others.
const MARGIN: usize = 4;

/// Up to which size a value is told by symbols alone.
pub(super) const MOST_BY_SYMBOLS: u8 = 14;

/// Which values the size of the next one depends on, as rows and columns from it, if the transform goes both ways.
pub(super) const NEAR_BOTH: [(usize, usize); 5] = [(0, 1), (1, 0), (1, 1), (0, 2), (2, 0)];

/// The same if it only goes along rows. For columns, it is the other way around.
const NEAR_ACROSS: [(usize, usize); 5] = [(0, 1), (1, 0), (0, 2), (0, 3), (0, 4)];

/// Which contexts a value has by its row and column, in a square transform (`Coeff_Base_Ctx_Offset`).
pub(super) const PLACES_SQUARE: [[u8; 5]; 5] = [
    [0, 1, 6, 6, 21],
    [1, 6, 6, 21, 21],
    [6, 6, 21, 21, 21],
    [6, 21, 21, 21, 21],
    [21, 21, 21, 21, 21],
];

/// The same in one that is higher than wide.
const PLACES_HIGH: [[u8; 5]; 5] = [
    [0, 11, 11, 11, 11],
    [11, 11, 11, 11, 11],
    [6, 6, 21, 21, 21],
    [6, 21, 21, 21, 21],
    [21, 21, 21, 21, 21],
];

/// The same in one that is wider than high.
const PLACES_WIDE: [[u8; 5]; 5] = [
    [0, 16, 6, 6, 21],
    [16, 16, 6, 21, 21],
    [16, 16, 21, 21, 21],
    [16, 16, 21, 21, 21],
    [16, 16, 21, 21, 21],
];

/// What a transform left behind for those next to it, in a byte so that it is quick to copy: how large its values are in
/// all, up to 63 (`AboveLevelContext`), and in the highest two bits the sign of the first one (`AboveDcContext`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Trace(u8);

impl Trace {
    /// `sum` is that of all values without their signs, and `is_negative` the sign of the first one if it isn't 0.
    pub(super) fn new(sum: u32, is_negative: Option<bool>) -> Self {
        let sum = sum.min(63).to_le_bytes()[0];
        let sign = match is_negative {
            None => 0_u8,
            Some(true) => 1,
            Some(false) => 2,
        };
        Self(sum.bitor(sign.shl(6_u32)))
    }

    /// Context for an all-zero transform, shared by the reader and the writer.
    pub(super) fn zero_context(
        plane: usize,
        is_whole: bool,
        above: &[Self],
        left: &[Self],
    ) -> usize {
        if plane == 0 {
            let largest = |traces: &[Trace]| traces.iter().map(|trace| trace.sum()).max();
            let above = largest(above).unwrap_or_default();
            let left = largest(left).unwrap_or_default();
            let (low, high) = (above.min(left), above.max(left));
            match (low, high) {
                _ if is_whole => 0,
                (0, 0) => 1,
                (0, _) => 2 + usize::from(high > 3),
                (_, ..=3) => 4,
                (..=3, _) => 5,
                _ => 6,
            }
        } else {
            let has_any = |traces: &[Trace]| traces.iter().any(|trace| trace.0 != 0);
            let start = if is_whole { 7 } else { 10 };
            start + usize::from(has_any(above)) + usize::from(has_any(left))
        }
    }

    /// How large the values are.
    fn sum(self) -> u8 {
        self.0.bitand(63)
    }

    /// The sign of the first value.
    pub(super) fn sign(self) -> i32 {
        match self.0.shr(6_u32) {
            0 => 0,
            1 => -1,
            _ => 1,
        }
    }
}

/// The values of a transform, and what is needed to read them.
pub(super) struct Values {
    /// Each value, row by row. Those of the transform that was read last have to be cleared before the next one.
    pub(super) all: [i32; MOST_SIDE * MOST_SIDE],

    /// How large each value is, up to 15, with a margin to the right and below.
    levels: [u8; (MOST_SIDE + MARGIN) * (MOST_SIDE + MARGIN)],
}

/// What was read of a transform.
#[derive(Clone, Copy, Debug)]
pub(super) struct Coded {
    /// What kind of transform it is.
    pub(super) kind: TransformKind,

    /// How many of its values may not be 0, in the order of the stream.
    pub(super) count: usize,
}

/// Which kinds of transforms can be chosen for a block.
#[derive(Clone, Copy, Debug)]
pub(super) struct Kinds {
    /// Whether the frame has fewer of them than usual (`reduced_tx_set`).
    pub(super) are_fewer: bool,

    /// Whether they are named at all, or always the usual one.
    pub(super) are_coded: bool,

    /// Whether the segment is lossless, which has a kind of its own instead.
    pub(super) is_lossless: bool,

    /// Kind at the corresponding luma position when predicting color by motion.
    pub(super) luma: Option<TransformKind>,
}

impl Values {
    pub(super) const fn new() -> Self {
        Self {
            all: [0; MOST_SIDE * MOST_SIDE],
            levels: [0; (MOST_SIDE + MARGIN) * (MOST_SIDE + MARGIN)],
        }
    }

    /// Reads how large the values are, from the last one that isn't 0 to the first.
    fn read_levels(
        &mut self,
        symbols: &mut Symbols<'_>,
        cdfs: &mut Coefficients,
        size: TransformSize,
        is_color: usize,
        (direction, order): (Direction, &[u16]),
    ) {
        let (width, height) = size.coded().units();
        let (width, height) = (4 * width as usize, 4 * height as usize);
        let stride = width + MARGIN;
        self.levels[..stride * (height + MARGIN)].fill(0);
        let group = size_group(size);
        let ends = &mut cdfs.last[group][is_color];
        let bases = &mut cdfs.level[group][is_color];
        let mores = &mut cdfs.more[group.min(3)][is_color];
        let places = match size.logs() {
            (across, down) if across == down => &PLACES_SQUARE,
            (across, down) if across < down => &PLACES_HIGH,
            _ => &PLACES_WIDE,
        };
        // How far the values are that the contexts depend on.
        let near = match direction {
            Direction::Both => NEAR_BOTH.map(|(row, column)| row * stride + column),
            Direction::Across => NEAR_ACROSS.map(|(row, column)| row * stride + column),
            Direction::Down => NEAR_ACROSS.map(|(column, row)| row * stride + column),
        };
        let nearest = match direction {
            Direction::Both => [1, stride, stride + 1],
            Direction::Across => [1, stride, 2],
            Direction::Down => [1, stride, 2 * stride],
        };
        let last = order.len() - 1;
        for (number, &place) in order.iter().enumerate().rev() {
            let (row, column) = (usize::from(place) / width, usize::from(place) % width);
            let at = row * stride + column;
            let mut level = if number == last {
                let area = width * height;
                let context = match number {
                    0 => 0,
                    _ if number <= area / 8 => 1,
                    _ if number <= area / 4 => 2,
                    _ => 3,
                };
                symbols.next(&mut ends[context]) + 1
            } else {
                let sum: u8 = near.iter().map(|near| self.levels[at + near].min(3)).sum();
                let size = usize::from(sum.div_ceil(2).min(4));
                let context = match direction {
                    Direction::Both if number == 0 => 0,
                    Direction::Both => size + usize::from(places[row.min(4)][column.min(4)]),
                    Direction::Across => size + 26 + 5 * column.min(2),
                    Direction::Down => size + 26 + 5 * row.min(2),
                };
                symbols.next(&mut bases[context])
            };
            if level > 2 {
                let sum: u8 = nearest.iter().map(|near| self.levels[at + near]).sum();
                let size = usize::from(sum.div_ceil(2).min(6));
                let is_first = match direction {
                    Direction::Both => row < 2 && column < 2,
                    Direction::Across => column == 0,
                    Direction::Down => row == 0,
                };
                let context = match (number, is_first) {
                    (0, _) => size,
                    (_, true) => size + 7,
                    (_, false) => size + 14,
                };
                for _ in 0..4 {
                    let more = symbols.next(&mut mores[context]);
                    level += more;
                    if more < 3 {
                        break;
                    }
                }
            }
            self.levels[at] = level.to_le_bytes()[0];
        }
    }

    /// Reads the signs of the values, and the rest of large ones. `sign` is the sum of the signs of the first values of
    /// the transforms around.
    fn read_signs(
        &mut self,
        symbols: &mut Symbols<'_>,
        signs: &mut [Cdf<2>; 3],
        size: TransformSize,
        order: &[u16],
        sign: i32,
    ) -> Result<Trace, Error> {
        let width = 4 * size.coded().units().0 as usize;
        let mut sum = 0_u32;
        let mut first = None;
        for (number, &place) in order.iter().enumerate() {
            let place = usize::from(place);
            let level = self.levels[place + place / width * MARGIN];
            if level == 0 {
                continue;
            }
            let is_negative = if number == 0 {
                let context = match sign {
                    0 => 0,
                    ..0 => 1,
                    1.. => 2,
                };
                let is_negative = symbols.is(&mut signs[context]);
                // This also counts if the value turns out to be 0 because it is too large.
                first = Some(is_negative);
                is_negative
            } else {
                symbols.flag()
            };
            let mut value = u32::from(level);
            if level > MOST_BY_SYMBOLS {
                value = (value - 1 + read_rest(symbols)?).bitand(0xF_FFFF);
            }
            sum = sum.saturating_add(value);
            let value = value.cast_signed();
            self.all[place] = if is_negative { -value } else { value };
        }
        Ok(Trace::new(sum, first))
    }
}

/// Which of the 5 groups of sizes a transform belongs to (`txSzCtx`).
fn size_group(size: TransformSize) -> usize {
    usize::from((size.shortest() + size.longest()).div_ceil(2))
}

/// Reads a number of at least 1 whose length comes first (`read_golomb`, but not lowered by 1).
fn read_rest(symbols: &mut Symbols<'_>) -> Result<u32, Error> {
    let mut bits = 0;
    while !symbols.flag() {
        bits += 1;
        if bits == 20 {
            return Err(Error::Value("golomb_length_bit"));
        }
    }
    Ok((1 << bits) + symbols.bits(bits))
}

/// Reads up to which value there are some that aren't 0.
fn read_count(
    symbols: &mut Symbols<'_>,
    cdfs: &mut Coefficients,
    size: TransformSize,
    is_color: usize,
    direction: Direction,
) -> usize {
    let (across, down) = size.coded().logs();
    let is_one_way = usize::from(direction != Direction::Both);
    let class = match across + down {
        0 => symbols.next(&mut cdfs.end_16[is_color][is_one_way]),
        1 => symbols.next(&mut cdfs.end_32[is_color][is_one_way]),
        2 => symbols.next(&mut cdfs.end_64[is_color][is_one_way]),
        3 => symbols.next(&mut cdfs.end_128[is_color][is_one_way]),
        4 => symbols.next(&mut cdfs.end_256[is_color][is_one_way]),
        5 => symbols.next(&mut cdfs.end_512[is_color]),
        _ => symbols.next(&mut cdfs.end_1024[is_color]),
    };
    // The classes are 1, 2, 3 to 4, 5 to 8 and so on.
    let Some(bits) = class.checked_sub(1) else {
        return 1;
    };
    let start = 1_usize.shl(bits) + 1;
    let Some(rest) = bits.checked_sub(1) else {
        return start;
    };
    let is_later = &mut cdfs.is_later[size_group(size)][is_color][rest];
    let more = usize::from(symbols.is(is_later)).shl(rest);
    let rest = symbols.bits(u32::from(rest.to_le_bytes()[0]));
    start + more + rest as usize
}

impl Values {
    /// Reads the kind and the values of a transform. `None` means that all are 0.
    ///
    /// `above` and `left` are the traces of the transforms there, as far as they are in the frame, and `is_whole` tells
    /// how the transform compares with the block: the same size for brightness, and not smaller for color.
    pub(super) fn read(
        &mut self,
        symbols: &mut Symbols<'_>,
        cdfs: &mut Cdfs,
        block: &Block,
        (plane, size, is_whole): (usize, TransformSize, bool),
        kinds: Kinds,
        (above, left): (&[Trace], &[Trace]),
    ) -> Result<Option<(Coded, Trace)>, Error> {
        let is_color = usize::from(plane > 0);
        let context = Trace::zero_context(plane, is_whole, above, left);
        let coefficients = &mut cdfs.coefficients;
        if symbols.is(&mut coefficients.is_zero[size_group(size)][context]) {
            return Ok(None);
        }

        let choice = if kinds.is_lossless {
            Choice::One
        } else {
            Choice::new(size, kinds.are_fewer, block.is_inter())
        };
        let kind = if plane > 0 {
            let kind = kinds.luma.unwrap_or_else(|| {
                block
                    .intra()
                    .chroma
                    .map_or(TransformKind::COSINES, |chroma| {
                        TransformKind::of(chroma.mode)
                    })
            });
            if choice.kinds().contains(&kind) {
                kind
            } else {
                TransformKind::COSINES
            }
        } else if kinds.are_coded {
            let intra = block.intra();
            let mode = intra.filter.map_or(intra.mode, Filter::mode) as usize;
            let shortest = usize::from(size.shortest());
            let number = match choice {
                Choice::One => 0,
                Choice::Two => symbols.next(&mut cdfs.modes.transform_2[shortest]),
                Choice::Five => symbols.next(&mut cdfs.modes.transform_5[shortest][mode]),
                Choice::Seven => symbols.next(&mut cdfs.modes.transform_7[shortest][mode]),
                Choice::Twelve => symbols.next(&mut cdfs.modes.transform_12),
                Choice::Sixteen => symbols.next(&mut cdfs.modes.transform_16[shortest]),
            };
            choice.kinds()[number]
        } else {
            TransformKind::COSINES
        };

        let direction = kind.direction();
        let count = read_count(symbols, coefficients, size, is_color, direction);
        let order = &size.order(direction)[..count];
        self.read_levels(symbols, coefficients, size, is_color, (direction, order));
        let sign = iter::chain(above, left).map(|trace| trace.sign()).sum();
        let signs = &mut coefficients.is_negative[is_color];
        let trace = self.read_signs(symbols, signs, size, order, sign)?;
        Ok(Some((Coded { kind, count }, trace)))
    }
}

/// The traces of the transforms at one edge, for each plane.
#[derive(Debug)]
pub(super) struct Edge {
    /// One trace for every 4 samples of the plane.
    pub(super) planes: [Vec<Trace>; 3],

    /// How often each plane is halved along the edge.
    halvings: [u8; 3],
}

impl Edge {
    /// Bytes for the traces of the three planes, including transforms that extend past the edge.
    pub(super) fn bytes(length: u32) -> u64 {
        3 * (u64::from(length) + 16) * size_of::<Trace>() as u64
    }

    /// An edge of that many units of 4 samples of brightness, and some more for transforms that go beyond the frame.
    pub(super) fn new(length: usize, halvings: [u8; 3]) -> Self {
        Self {
            planes: array::from_fn(|_| vec![Trace::default(); length + 16]),
            halvings,
        }
    }

    /// Forgets the traces in a part of the first planes. It is in units of 4 samples of brightness, and may start or end
    /// within a unit of the color planes.
    pub(super) fn clear(&mut self, planes: usize, part: &Range<usize>) {
        for (traces, half) in self.planes.iter_mut().zip(self.halvings).take(planes) {
            let last = (part.end - 1).shr(half);
            traces[part.start.shr(half)..=last].fill(Trace::default());
        }
    }

    /// Notes what a transform left behind.
    pub(super) fn set(&mut self, plane: usize, part: Range<usize>, trace: Trace) {
        self.planes[plane][part].fill(trace);
    }
}
