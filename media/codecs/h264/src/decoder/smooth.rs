//! Smooths the edges between blocks (section 8.7).

use core::array;
use core::ops::{BitAnd, BitOr, Range, Shl, Shr};

use crate::Smoothed;
use crate::decoder::canvas::{Canvas, Pixel, Wide};
use crate::decoder::motion::Motion;
use crate::decoder::picture::{Building, Macroblock, Settings};
use crate::decoder::quantizer::{below, color_quantizer};

/// From which step on an edge is not smoothed, by the quantizer (alpha' in table 8-16).
const ALPHA: [u8; 52] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 4, 5, 6, 7, 8, 9, 10, 12, 13, //
    15, 17, 20, 22, 25, 28, 32, 36, 40, 45, 50, 56, 63, 71, 80, 90, 101, 113, 127, 144, 162, 182,
    203, 226, 255, 255,
];

/// The same for steps next to the edge (beta' in table 8-16).
const BETA: [u8; 52] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, //
    6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13, 14, 14, 15, 15, 16, 16, 17, 17, 18, 18,
];

/// How much samples may change at most, for edges of the strengths 1 to 3 (table 8-17).
const CHANGES: [[u8; 52]; 3] = [
    [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, //
        1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 4, 5, 6, 6, 7, 8, 9, 10, 11, 13,
    ],
    [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, //
        1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 5, 5, 6, 7, 8, 8, 10, 11, 12, 13, 15, 17,
    ],
    [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, //
        1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 4, 5, 6, 6, 7, 8, 9, 10, 11, 13, 14, 16, 18, 20, 23, 25,
    ],
];

/// How much each of the edges of a macroblock is smoothed (`bS`): first the four between its columns of blocks of 4x4
/// of luma, then those between its rows, the outer one first each time. An edge has a strength for each block along it:
/// 0 for not at all, up to 3, and 4 for the most, which holds for the whole edge.
type Strengths = [[[u8; 4]; 4]; 2];

/// How an edge is smoothed.
#[derive(Clone, Copy)]
struct Edge<W> {
    /// From which step on it is not.
    alpha: W,

    /// The same for the steps next to it.
    beta: W,

    /// How much samples may change, for each strength up to 3. For the one above, more samples do, and by any amount.
    changes: [W; 4],

    /// Whether only the two samples right at the edge change, as in planes of color with fewer samples.
    is_narrow: bool,
}

/// A macroblock whose edges are to be smoothed.
#[derive(Clone, Copy)]
struct Smoothing {
    /// Its number among [`Building::macroblocks`].
    index: usize,

    /// The same in its plane.
    place: usize,

    /// The macroblocks on the left and above, if the edge to them is like all others.
    near: [Option<usize>; 2],

    settings: Settings,
}

/// The edges between a macroblock and pairs of which the rows are of another kind.
#[derive(Default)]
struct Mixed {
    /// The edge to the pair on the left. If this macroblock has the rows of a field, the first part is the first half of
    /// its rows, which are next to the first macroblock of the pair. Else it is every second row, which are those of the
    /// top field there.
    left: [Option<Part>; 2],

    /// The edge to the pair above of which each macroblock has the rows of one field, if this one has all rows. It is
    /// smoothed for each field.
    above: [Option<Part>; 2],
}

/// The part of an edge that belongs to one macroblock on the other side.
#[derive(Clone, Copy)]
struct Part {
    /// The number of that macroblock.
    other: usize,

    strengths: [u8; 4],
}

impl<S: Pixel> Building<S> {
    /// Smooths the edges in some planes that have their macroblocks in common, from number `first` on. The first plane is
    /// luma, or stored like it.
    pub(crate) fn smooth(&mut self, planes: Range<usize>, first: usize) {
        for address in 0..self.size {
            let place = self.place(address);
            let Some(mut own) = self.smoothing(first, place) else {
                continue;
            };
            let mixed = if self.has_pairs {
                self.mixed_edges(&mut own)
            } else {
                None
            };
            let strengths = self.strengths(own.index, own.near);
            if mixed.is_none() && strengths == Strengths::default() {
                continue;
            }
            for plane in planes.clone() {
                let offsets = own.settings.chroma_offsets;
                let offset = (plane > planes.start).then(|| offsets[plane - 1]);
                self.smooth_macroblock(plane, offset, own, &strengths, mixed.as_ref());
            }
        }
    }

    /// The macroblock at this place, if its edges are to be smoothed. Those near it are the ones next to it in its plane.
    fn smoothing(&self, first: usize, place: usize) -> Option<Smoothing> {
        let index = first + place;
        let own = &self.macroblocks[index];
        let settings = self.settings(own)?;
        if settings.deblocking.edges == Smoothed::None {
            return None;
        }
        let across = self.width;
        let column = place % across;
        let near = |is_there: bool, distance: usize| {
            let other = is_there.then(|| index - distance)?;
            self.is_smoothed(own, settings, other).then_some(other)
        };
        Some(Smoothing {
            index,
            place,
            near: [near(column > 0, 1), near(place >= across, across)],
            settings,
        })
    }

    /// Whether the edge between a macroblock and another one is to be smoothed.
    fn is_smoothed(&self, own: &Macroblock, settings: Settings, other: usize) -> bool {
        let other = &self.macroblocks[other];
        other.slice != 0 && (other.slice == own.slice || settings.deblocking.edges == Smoothed::All)
    }

    /// The edges to pairs with rows of another kind, in a picture that has pairs. This also corrects which macroblocks are
    /// near the edges that are like all others.
    fn mixed_edges(&self, smoothing: &mut Smoothing) -> Option<Mixed> {
        let across = self.width;
        let Smoothing {
            index,
            place,
            settings,
            ..
        } = *smoothing;
        let (column, row) = (place % across, place / across);
        let own = &self.macroblocks[index];
        let usable = |other: usize| self.is_smoothed(own, settings, other).then_some(other);
        let pair = |first: usize| [first, first + across].map(usable);
        let second = row % 2;
        let first = index - second * across;
        let mut mixed = Mixed::default();
        if column > 0 && self.macroblocks[first - 1].is_field != own.is_field {
            smoothing.near[0] = None;
            mixed.left = self.beside(index, second, pair(first - 1));
        }
        let above = (row > 1).then(|| first - 2 * across);
        let has_fields = above.is_some_and(|above| self.macroblocks[above].is_field);
        if own.is_field {
            // The one with the rows of the same field, or the nearest one.
            let other = above.map(|above| match second {
                0 if has_fields => above,
                _ => above + across,
            });
            smoothing.near[1] = other.and_then(usable);
        } else if second == 0 && has_fields {
            smoothing.near[1] = None;
            mixed.above = above.map_or([None; 2], pair).map(|other| {
                let other = other?;
                let strengths =
                    array::from_fn(|column| self.mixed([index, other], [column, 12 + column], 3));
                Some(Part { other, strengths })
            });
        }
        let has_any = mixed.left.iter().chain(&mixed.above).any(Option::is_some);
        has_any.then_some(mixed)
    }

    /// The edge between a macroblock, which is the first (0) or the second one of its pair, and a pair on the left whose
    /// rows are of another kind.
    fn beside(&self, index: usize, second: usize, pair: [Option<usize>; 2]) -> [Option<Part>; 2] {
        let is_field = self.macroblocks[index].is_field;
        array::from_fn(|half| {
            let other = pair[half]?;
            let strengths = array::from_fn(|place| {
                let (row, there) = if is_field {
                    (2 * half + place / 2, place)
                } else {
                    (place, 2 * second + place / 2)
                };
                self.mixed([index, other], [4 * row, 4 * there + 3], 4)
            });
            Some(Part { other, strengths })
        })
    }

    /// How much the edge between two blocks of macroblocks is smoothed if only one of them has the rows of a field.
    /// `most` is for those that are not made from other pictures.
    fn mixed(&self, macroblocks: [usize; 2], blocks: [usize; 2], most: u8) -> u8 {
        let [own, other] = macroblocks.map(|index| &self.macroblocks[index]);
        let has_levels =
            |macroblock: &Macroblock, block: usize| macroblock.coded.shr(block).bitand(1) != 0;
        if own.coding.is_intra() || other.coding.is_intra() {
            most
        } else if has_levels(own, blocks[0]) || has_levels(other, blocks[1]) {
            2
        } else {
            1
        }
    }

    /// Smooths the edges of a macroblock in a plane. `offset` says how the quantizer of color differs.
    fn smooth_macroblock(
        &mut self,
        plane: usize,
        offset: Option<i8>,
        smoothing: Smoothing,
        strengths: &Strengths,
        mixed: Option<&Mixed>,
    ) {
        let Smoothing {
            index,
            place,
            near,
            settings,
        } = smoothing;
        let (width, height) = self.block(plane);
        let bits = self.frame.format().bits(plane);
        let quantizer = |index: usize| {
            let luma = self.macroblocks[index].quantizer;
            i32::from(offset.map_or(luma, |offset| color_quantizer(luma, offset, below(bits))))
        };
        let own = quantizer(index);
        let is_narrow = plane > 0 && self.has_small_color();
        let new = |quantizer: i32| Edge::<S::Wide>::new(settings, quantizer, is_narrow, bits);
        let inner = new(own);
        let outer = |other: usize| new((own + quantizer(other) + 1).shr(1_u32));
        // Mapping the array instead takes much longer, as each edge is then moved several times.
        let [left, above] = near;
        let left = left.and_then(outer);
        let above = above.and_then(outer);
        let mixed = mixed.map(|mixed| {
            let part = |part: Option<Part>| {
                let Part { other, strengths } = part?;
                Some((outer(other)?, strengths))
            };
            (mixed.left.map(part), mixed.above.map(part))
        });
        let macroblock = &self.macroblocks[index];
        let step = if macroblock.has_eight && !is_narrow {
            8
        } else {
            4
        };
        let is_field = macroblock.is_field;
        let (column, row, field) = self.position(place, is_field);
        if let Some((parts, _)) = mixed {
            for (half, part) in parts.into_iter().enumerate() {
                let Some((edge, strengths)) = part else {
                    continue;
                };
                let (field, row) = if is_field {
                    (field, row * height + half * height / 2)
                } else {
                    (Some(half), row * height / 2)
                };
                let mut canvas = self.canvas(plane, field);
                let at = row * canvas.stride + column * width;
                canvas.smooth_columns(at, height / 2, edge, strengths);
            }
        }
        let mut canvas = self.canvas(plane, field);
        let stride = canvas.stride;
        let at = row * height * stride + column * width;
        for x in (0..width).step_by(step) {
            let edge = if x == 0 { left } else { inner };
            if let Some(edge) = edge {
                canvas.smooth_columns(at + x, height, edge, strengths[0][x * 4 / width]);
            }
        }
        if let Some((_, parts)) = mixed {
            for (field, part) in parts.into_iter().enumerate() {
                let Some((edge, strengths)) = part else {
                    continue;
                };
                let mut canvas = self.canvas(plane, Some(field));
                let at = row / 2 * height * canvas.stride + column * width;
                canvas.smooth_rows(at, width, edge, strengths);
            }
        }
        let mut canvas = self.canvas(plane, field);
        for y in (0..height).step_by(step) {
            let edge = if y == 0 { above } else { inner };
            if let Some(edge) = edge {
                canvas.smooth_rows(at + y * stride, width, edge, strengths[1][y * 4 / height]);
            }
        }
    }

    /// How much the edges of a macroblock are smoothed, where those on the left and above are `near` (section 8.7.2.1).
    fn strengths(&self, index: usize, near: [Option<usize>; 2]) -> Strengths {
        let own = &self.macroblocks[index];
        let is_field = self.field.is_some() || own.is_field;
        // The rows of a macroblock above can only be of another kind if these are of a field.
        let is_mixed = |way: usize, other: usize| {
            way == 1 && self.has_pairs && own.is_field != self.macroblocks[other].is_field
        };
        // Rows of a field are further apart, so edges between them are smoothed less.
        let most = [4, if is_field { 3 } else { 4 }];
        if own.coding.is_intra() {
            return array::from_fn(|way| {
                let outer = if near[way].is_some() { most[way] } else { 0 };
                [[outer; 4], [3; 4], [3; 4], [3; 4]]
            });
        }
        let motion = self.origin(index);
        let mut strengths = Strengths::default();
        for (way, strengths) in strengths.iter_mut().enumerate() {
            // How far the blocks on both sides of an edge are apart, and those along it.
            let (step, along) = if way == 0 { (1, 4) } else { (4, 1) };
            if let Some(other) = near[way] {
                let there = &self.macroblocks[other];
                strengths[0] = if there.coding.is_intra() {
                    [most[way]; 4]
                } else if is_mixed(way, other) {
                    array::from_fn(|place| self.mixed([index, other], [place, 12 + place], 3))
                } else {
                    array::from_fn(|place| {
                        let blocks = [place * along, place * along + 3 * step];
                        let coded = [own.coded, there.coded];
                        strength(blocks, coded, [motion, self.origin(other)], is_field)
                    })
                };
            }
            for (edge, strengths) in strengths.iter_mut().enumerate().skip(1) {
                *strengths = array::from_fn(|place| {
                    let block = place * along + edge * step;
                    strength([block, block - step], [own.coded; 2], [motion; 2], is_field)
                });
            }
        }
        strengths
    }

    /// Where a macroblock that depends on other pictures comes from. The second one is only there if any slice of the
    /// picture has two lists.
    fn origin(&self, index: usize) -> [Option<&Motion>; 2] {
        [self.motion[0].get(index), self.motion[1].get(index)]
    }

    /// Those of the slice that a macroblock is in, if it was decoded.
    fn settings(&self, macroblock: &Macroblock) -> Option<Settings> {
        let index = (macroblock.slice as usize).checked_sub(1)?;
        self.slices.get(index).copied()
    }
}

/// How much the edge between two blocks of 4x4 is smoothed that both come from other pictures, by their numbers in their
/// macroblocks, which blocks there have levels, where those come from, and whether they are in a field.
fn strength(
    blocks: [usize; 2],
    coded: [u16; 2],
    motion: [[Option<&Motion>; 2]; 2],
    is_field: bool,
) -> u8 {
    let [block, other] = blocks;
    let has_levels = coded[0].shr(block).bitor(coded[1].shr(other)).bitand(1_u16);
    if has_levels != 0 {
        2
    } else {
        let is_near =
            |list: usize, other_list: usize| match (motion[0][list], motion[1][other_list]) {
                (Some(motion), Some(there)) => motion.is_near(block, there, other, is_field),
                _ => true,
            };
        // It doesn't matter which of the two lists a picture was in.
        let is_same = is_near(0, 0) && is_near(1, 1)
            || motion[0][1].is_some() && is_near(0, 1) && is_near(1, 0);
        (!is_same).into()
    }
}

impl<W: Wide> Edge<W> {
    /// `quantizer` is the mean of those on both sides. Nothing if no step at all is small enough.
    fn new(settings: Settings, quantizer: i32, is_narrow: bool, bits: u8) -> Option<Self> {
        let deblocking = settings.deblocking;
        let place =
            |offset: i8| (quantizer + i32::from(offset)).clamp(0, 51).unsigned_abs() as usize;
        // With more bits, the same steps are larger numbers. The largest one is 255 times 2 to the power of 6.
        let scaled = |value: u8| W::from(i16::from(value).shl(bits - 8));
        let alpha = ALPHA[place(deblocking.alpha)];
        let beta = BETA[place(deblocking.beta)];
        let [one, two, three] = CHANGES.map(|changes| changes[place(deblocking.alpha)]);
        (alpha > 0 && beta > 0).then_some(Self {
            alpha: scaled(alpha),
            beta: scaled(beta),
            changes: [0, one, two, three].map(scaled),
            is_narrow,
        })
    }
}

/// Samples on both sides of an edge, at 8 places along it. The edge is in the middle: `p3` to `p0`, then `q0` to `q3`.
type Lanes<W> = [[W; 8]; 8];

impl<S: Pixel> Canvas<'_, S> {
    /// Smooths an edge of `length` samples between columns. The first one on the right of it is `at`. Each quarter of it
    /// has a strength.
    fn smooth_columns(
        &mut self,
        at: usize,
        length: usize,
        edge: Edge<S::Wide>,
        strengths: [u8; 4],
    ) {
        if strengths == [0; 4] {
            return;
        }
        let most = S::of(self.most).wide();
        if length < 8 {
            self.smooth_few_columns(at, edge, strengths);
            return;
        }
        let rows = self.samples[at - 4..].chunks_mut(self.stride).take(length);
        let mut rows = rows.filter_map(|row| row.first_chunk_mut::<8>());
        for start in (0..length).step_by(8) {
            let Some(mut rows) = eight(&mut rows) else {
                return;
            };
            let mut lanes = [[S::Wide::default(); 8]; 8];
            for (place, row) in rows.iter().enumerate() {
                for (lane, sample) in lanes.iter_mut().zip(row.iter()) {
                    lane[place] = sample.wide();
                }
            }
            if edge.smooth(&mut lanes, along(strengths, start, length), most) {
                for (place, row) in rows.iter_mut().enumerate() {
                    for (lane, sample) in lanes.iter().zip(row.iter_mut()) {
                        *sample = S::of_wide(lane[place]);
                    }
                }
            }
        }
    }

    /// The same for an edge of 4 samples, as there are in color between macroblocks with rows of different kinds.
    fn smooth_few_columns(&mut self, at: usize, edge: Edge<S::Wide>, [a, b, c, d]: [u8; 4]) {
        let most = S::of(self.most).wide();
        let mut lanes = [[S::Wide::default(); 8]; 8];
        let start = |place: usize| at - 4 + place * self.stride;
        let starts: [usize; 4] = array::from_fn(start);
        for (place, start) in starts.into_iter().enumerate() {
            for (lane, sample) in lanes.iter_mut().zip(&self.samples[start..]) {
                lane[place] = sample.wide();
            }
        }
        if edge.smooth(&mut lanes, [a, b, c, d, 0, 0, 0, 0], most) {
            for (place, start) in starts.into_iter().enumerate() {
                for (lane, sample) in lanes.iter().zip(&mut self.samples[start..]) {
                    *sample = S::of_wide(lane[place]);
                }
            }
        }
    }

    /// The same between rows. The first sample below the edge is `at`.
    fn smooth_rows(&mut self, at: usize, length: usize, edge: Edge<S::Wide>, strengths: [u8; 4]) {
        if strengths == [0; 4] {
            return;
        }
        let most = S::of(self.most).wide();
        for start in (0..length).step_by(8) {
            let at = at + start;
            let rows = self.samples[at - 4 * self.stride..].chunks_mut(self.stride);
            let mut rows = rows.filter_map(|row| row.first_chunk_mut::<8>());
            let Some(mut rows) = eight(&mut rows) else {
                return;
            };
            let mut lanes = [[S::Wide::default(); 8]; 8];
            for (lane, row) in lanes.iter_mut().zip(&rows) {
                *lane = row.map(S::wide);
            }
            if edge.smooth(&mut lanes, along(strengths, start, length), most) {
                for (row, lane) in rows.iter_mut().zip(lanes) {
                    **row = lane.map(S::of_wide);
                }
            }
        }
    }
}

/// The strengths at 8 places from `start` on, along an edge of `length` samples, which are 8 or 16.
fn along([a, b, c, d]: [u8; 4], start: usize, length: usize) -> [u8; 8] {
    match (length, start) {
        (8, _) => [a, a, b, b, c, c, d, d],
        (_, 0) => [a, a, a, a, b, b, b, b],
        _ => [c, c, c, c, d, d, d, d],
    }
}

/// The next eight, if there are as many.
fn eight<T>(all: &mut impl Iterator<Item = T>) -> Option<[T; 8]> {
    let mut next = || all.next();
    Some([
        next()?,
        next()?,
        next()?,
        next()?,
        next()?,
        next()?,
        next()?,
        next()?,
    ])
}

impl<W: Wide> Edge<W> {
    /// Smooths the samples, each place along the edge with its own strength, unless the steps between them are too large
    /// for that everywhere.
    fn smooth(&self, lanes: &mut Lanes<W>, strengths: [u8; 8], most: W) -> bool {
        let [_, _, p1, p0, q0, q1, ..] = *lanes;
        // Whether the steps are small enough to come from the quantizer (`filterSamplesFlag`).
        let is_smoothed: [bool; 8] = array::from_fn(|place| {
            (strengths[place] > 0)
                .bitand(distance(p0[place], q0[place]) < self.alpha)
                .bitand(distance(p1[place], p0[place]) < self.beta)
                .bitand(distance(q1[place], q0[place]) < self.beta)
        });
        if is_smoothed == [false; 8] {
            return false;
        }
        let is_strongest = strengths[0] == 4;
        let changes = strengths.map(|strength| self.changes[usize::from(strength % 4)]);
        match (is_strongest, self.is_narrow) {
            (false, true) => shift(lanes, is_smoothed, changes, most),
            (false, false) => self.shift_more(lanes, is_smoothed, changes, most),
            (true, true) => mix(lanes, is_smoothed),
            (true, false) => self.blur(lanes, is_smoothed),
        }
        true
    }

    /// The same as [`shift`], and those next to the two samples also change if it is flat there.
    fn shift_more(&self, lanes: &mut Lanes<W>, is_smoothed: [bool; 8], changes: [W; 8], most: W) {
        let zero = W::default();
        let [_, p2, p1, p0, q0, q1, q2, _] = *lanes;
        let mut new = [p1, p0, q0, q1];
        for place in 0..8 {
            let [p2, p1, p0] = [p2[place], p1[place], p0[place]];
            let [q2, q1, q0] = [q2[place], q1[place], q0[place]];
            let is_flat_before = is_smoothed[place].bitand(distance(p2, p0) < self.beta);
            let is_flat_after = is_smoothed[place].bitand(distance(q2, q0) < self.beta);
            let more = |is_flat: bool| if is_flat { W::from(1) } else { zero };
            let change = changes[place];
            let widest = change + more(is_flat_before) + more(is_flat_after);
            let widest = if is_smoothed[place] { widest } else { zero };
            let step = step([p1, p0, q0, q1], widest);
            let middle = (p0 + q0 + W::from(1)).shr(1);
            let p_change = if is_flat_before { change } else { zero };
            let q_change = if is_flat_after { change } else { zero };
            new[0][place] = p1 + within((p2 + middle - p1 - p1).shr(1), p_change);
            new[1][place] = (p0 + step).max(zero).min(most);
            new[2][place] = (q0 - step).max(zero).min(most);
            new[3][place] = q1 + within((q2 + middle - q1 - q1).shr(1), q_change);
        }
        lanes[2..6].copy_from_slice(&new);
    }

    /// The same as [`mix`], and three samples change on each side where it is flat.
    fn blur(&self, lanes: &mut Lanes<W>, is_smoothed: [bool; 8]) {
        let small = self.alpha.shr(2) + W::from(2);
        let [two, four] = [2, 4].map(W::from);
        let [p3, p2, p1, p0, q0, q1, q2, q3] = *lanes;
        mix(lanes, is_smoothed);
        for place in 0..8 {
            let [p3, p2, p1, p0] = [p3[place], p2[place], p1[place], p0[place]];
            let [q3, q2, q1, q0] = [q3[place], q2[place], q1[place], q0[place]];
            let is_small = is_smoothed[place].bitand(distance(p0, q0) < small);
            let is_flat_before = is_small.bitand(distance(p2, p0) < self.beta);
            let is_flat_after = is_small.bitand(distance(q2, q0) < self.beta);
            // What the samples of each side have in common.
            let sum = p0 + q0;
            let p = p2 + p1 + sum;
            let q = q2 + q1 + sum;
            let new = [
                (p + p3 + p3 + p2 + p2 + four).shr(3),
                (p + two).shr(2),
                (p + p1 + sum + q1 + four).shr(3),
                (q + q1 + sum + p1 + four).shr(3),
                (q + two).shr(2),
                (q + q3 + q3 + q2 + q2 + four).shr(3),
            ];
            let is_flat = [
                is_flat_before,
                is_flat_before,
                is_flat_before,
                is_flat_after,
                is_flat_after,
                is_flat_after,
            ];
            for (lane, (new, is_flat)) in lanes[1..7].iter_mut().zip(new.into_iter().zip(is_flat)) {
                lane[place] = if is_flat { new } else { lane[place] };
            }
        }
    }
}

/// The two samples at the edge come closer to each other, by a bit more than `changes` at most (section 8.7.2.3).
fn shift<W: Wide>(lanes: &mut Lanes<W>, is_smoothed: [bool; 8], changes: [W; 8], most: W) {
    let zero = W::default();
    let [_, _, p1, p0, q0, q1, ..] = *lanes;
    for place in 0..8 {
        let [p1, p0, q0, q1] = [p1[place], p0[place], q0[place], q1[place]];
        let widest = if is_smoothed[place] {
            changes[place] + W::from(1)
        } else {
            zero
        };
        let step = step([p1, p0, q0, q1], widest);
        lanes[3][place] = (p0 + step).max(zero).min(most);
        lanes[4][place] = (q0 - step).max(zero).min(most);
    }
}

/// The two samples at the edge change by any amount (section 8.7.2.4).
fn mix<W: Wide>(lanes: &mut Lanes<W>, is_smoothed: [bool; 8]) {
    let [_, _, p1, p0, q0, q1, ..] = *lanes;
    for place in 0..8 {
        let [p1, p0, q0, q1] = [p1[place], p0[place], q0[place], q1[place]];
        let p = (p1 + p1 + p0 + q1 + W::from(2)).shr(2);
        let q = (q1 + q1 + q0 + p1 + W::from(2)).shr(2);
        lanes[3][place] = if is_smoothed[place] { p } else { p0 };
        lanes[4][place] = if is_smoothed[place] { q } else { q0 };
    }
}

/// How much the two samples at the edge come closer to each other, by `most` at most (equation 8-467).
fn step<W: Wide>([p1, p0, q0, q1]: [W; 4], most: W) -> W {
    let step = q0 - p0;
    let twice = step + step;
    within((twice + twice + p1 - q1 + W::from(4)).shr(3), most)
}

/// `value`, or whichever is nearest to it from -`most` to `most`.
fn within<W: Wide>(value: W, most: W) -> W {
    value.min(most).max(W::default() - most)
}

fn distance<W: Wide>(a: W, b: W) -> W {
    a.max(b) - a.min(b)
}
