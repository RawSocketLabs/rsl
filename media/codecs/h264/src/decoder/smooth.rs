//! Smooths the edges between blocks (section 8.7).

use core::array;
use core::ops::{BitAnd, Shl, Shr};

use crate::Smoothed;
use crate::decoder::canvas::{Canvas, Pixel, Wide};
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

/// How much samples may change at most, for edges of strength 3 (table 8-17).
const CHANGE: [u8; 52] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, //
    1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 4, 5, 6, 6, 7, 8, 9, 10, 11, 13, 14, 16, 18, 20, 23, 25,
];

/// How an edge is smoothed.
#[derive(Clone, Copy)]
struct Edge<W> {
    /// From which step on it is not.
    alpha: W,

    /// The same for the steps next to it.
    beta: W,

    /// How much samples may change, for the edges inside a macroblock. Without it, more samples do, and by any amount.
    change: Option<W>,

    /// Whether only the two samples right at the edge change, as in planes of color with fewer samples.
    is_narrow: bool,
}

impl<S: Pixel> Building<S> {
    /// Smooths the edges in a plane. `first` is the number of its first macroblock. `is_luma` says which quantizer it
    /// has.
    pub(crate) fn smooth(&mut self, plane: usize, first: usize, is_luma: bool) {
        let (width, height) = self.block(plane);
        let across = self.width;
        let bits = self.frame.format().bits(plane);
        for index in 0..self.size {
            let own = self.macroblocks[first + index];
            let Some(settings) = self.settings(&own) else {
                continue;
            };
            if settings.deblocking.edges == Smoothed::None {
                continue;
            }
            let near = |is_there: bool, distance: usize| {
                let other = is_there.then(|| self.macroblocks[first + index - distance])?;
                let is_same = other.slice == own.slice;
                let is_smoothed = is_same || settings.deblocking.edges == Smoothed::All;
                (other.slice != 0 && is_smoothed).then_some(other)
            };
            let left = near(index % across > 0, 1);
            let above = near(index >= across, across);
            let quantizer = |macroblock: &Macroblock| {
                let luma = macroblock.quantizer;
                i32::from(if is_luma {
                    luma
                } else {
                    color_quantizer(luma, settings.chroma_offsets[plane - 1], below(bits))
                })
            };
            let own_quantizer = quantizer(&own);
            let is_narrow = plane > 0 && self.has_small_color();
            let edge = |other: Option<&Macroblock>| {
                let mean = other.map_or(own_quantizer, |other| {
                    (own_quantizer + quantizer(other) + 1).shr(1_u32)
                });
                Edge::new(settings, mean, other.is_some(), is_narrow, bits)
            };
            let edges = (
                left.as_ref().and_then(|left| edge(Some(left))),
                above.as_ref().and_then(|above| edge(Some(above))),
                edge(None),
            );
            let mut canvas = self.canvas(plane);
            let stride = canvas.stride;
            let at = index / across * height * stride + index % across * width;
            if let Some(edge) = edges.0 {
                canvas.smooth_columns(at, height, edge);
            }
            if let Some(edge) = edges.2 {
                for x in inner_edges(width, own.has_eight && !is_narrow) {
                    canvas.smooth_columns(at + x, height, edge);
                }
            }
            if let Some(edge) = edges.1 {
                canvas.smooth_rows(at, width, edge);
            }
            if let Some(edge) = edges.2 {
                for y in inner_edges(height, own.has_eight && !is_narrow) {
                    canvas.smooth_rows(at + y * stride, width, edge);
                }
            }
        }
    }

    /// Those of the slice that a macroblock is in, if it was decoded.
    fn settings(&self, macroblock: &Macroblock) -> Option<Settings> {
        let index = (macroblock.slice as usize).checked_sub(1)?;
        self.slices.get(index).copied()
    }
}

/// Where the edges between the blocks of a macroblock are that has so many samples in a row or in a column.
fn inner_edges(size: usize, has_eight: bool) -> impl Iterator<Item = usize> {
    let step = if has_eight { 8 } else { 4 };
    (step..size).step_by(step)
}

impl<W: Wide> Edge<W> {
    /// `quantizer` is the mean of those on both sides. `is_outer` says whether the edge is one of the macroblock.
    /// Nothing if no step at all is small enough.
    fn new(
        settings: Settings,
        quantizer: i32,
        is_outer: bool,
        is_narrow: bool,
        bits: u8,
    ) -> Option<Self> {
        let deblocking = settings.deblocking;
        let place =
            |offset: i8| (quantizer + i32::from(offset)).clamp(0, 51).unsigned_abs() as usize;
        // With more bits, the same steps are larger numbers. The largest one is 255 times 2 to the power of 6.
        let scaled = |value: u8| W::from(i16::from(value).shl(bits - 8));
        let alpha = ALPHA[place(deblocking.alpha)];
        let beta = BETA[place(deblocking.beta)];
        let change = CHANGE[place(deblocking.alpha)];
        (alpha > 0 && beta > 0).then_some(Self {
            alpha: scaled(alpha),
            beta: scaled(beta),
            change: (!is_outer).then_some(scaled(change)),
            is_narrow,
        })
    }
}

/// Samples on both sides of an edge, at 8 places along it. The edge is in the middle: `p3` to `p0`, then `q0` to `q3`.
type Lanes<W> = [[W; 8]; 8];

impl<S: Pixel> Canvas<'_, S> {
    /// Smooths an edge of `length` samples between columns. The first one on the right of it is `at`.
    fn smooth_columns(&mut self, at: usize, length: usize, edge: Edge<S::Wide>) {
        let most = S::of(self.most).wide();
        let rows = self.samples[at - 4..].chunks_mut(self.stride).take(length);
        let mut rows = rows.filter_map(|row| row.first_chunk_mut::<8>());
        while let Some(mut rows) = eight(&mut rows) {
            let mut lanes = [[S::Wide::default(); 8]; 8];
            for (place, row) in rows.iter().enumerate() {
                for (lane, sample) in lanes.iter_mut().zip(row.iter()) {
                    lane[place] = sample.wide();
                }
            }
            if edge.smooth(&mut lanes, most) {
                for (place, row) in rows.iter_mut().enumerate() {
                    for (lane, sample) in lanes.iter().zip(row.iter_mut()) {
                        *sample = S::of_wide(lane[place]);
                    }
                }
            }
        }
    }

    /// The same between rows. The first sample below the edge is `at`.
    fn smooth_rows(&mut self, at: usize, length: usize, edge: Edge<S::Wide>) {
        let most = S::of(self.most).wide();
        for at in (at..at + length).step_by(8) {
            let rows = self.samples[at - 4 * self.stride..].chunks_mut(self.stride);
            let mut rows = rows.filter_map(|row| row.first_chunk_mut::<8>());
            let Some(mut rows) = eight(&mut rows) else {
                return;
            };
            let mut lanes = [[S::Wide::default(); 8]; 8];
            for (lane, row) in lanes.iter_mut().zip(&rows) {
                *lane = row.map(S::wide);
            }
            if edge.smooth(&mut lanes, most) {
                for (row, lane) in rows.iter_mut().zip(lanes) {
                    **row = lane.map(S::of_wide);
                }
            }
        }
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
    /// Smooths the samples, unless the steps between them are too large for that everywhere.
    fn smooth(&self, lanes: &mut Lanes<W>, most: W) -> bool {
        let [_, _, p1, p0, q0, q1, ..] = *lanes;
        // Whether the steps are small enough to come from the quantizer (`filterSamplesFlag`).
        let is_smoothed: [bool; 8] = array::from_fn(|place| {
            (distance(p0[place], q0[place]) < self.alpha)
                .bitand(distance(p1[place], p0[place]) < self.beta)
                .bitand(distance(q1[place], q0[place]) < self.beta)
        });
        if is_smoothed == [false; 8] {
            return false;
        }
        match self.change {
            Some(change) if self.is_narrow => shift(lanes, is_smoothed, change, most),
            Some(change) => self.shift_more(lanes, is_smoothed, change, most),
            None if self.is_narrow => mix(lanes, is_smoothed),
            None => self.blur(lanes, is_smoothed),
        }
        true
    }

    /// The same as [`shift`], and those next to the two samples also change if it is flat there.
    fn shift_more(&self, lanes: &mut Lanes<W>, is_smoothed: [bool; 8], change: W, most: W) {
        let zero = W::default();
        let [_, p2, p1, p0, q0, q1, q2, _] = *lanes;
        let mut new = [p1, p0, q0, q1];
        for place in 0..8 {
            let [p2, p1, p0] = [p2[place], p1[place], p0[place]];
            let [q2, q1, q0] = [q2[place], q1[place], q0[place]];
            let is_flat_before = is_smoothed[place].bitand(distance(p2, p0) < self.beta);
            let is_flat_after = is_smoothed[place].bitand(distance(q2, q0) < self.beta);
            let more = |is_flat: bool| if is_flat { W::from(1) } else { zero };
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

/// The two samples at the edge come closer to each other, by a bit more than `change` at most (section 8.7.2.3).
fn shift<W: Wide>(lanes: &mut Lanes<W>, is_smoothed: [bool; 8], change: W, most: W) {
    let zero = W::default();
    let [_, _, p1, p0, q0, q1, ..] = *lanes;
    for place in 0..8 {
        let [p1, p0, q0, q1] = [p1[place], p0[place], q0[place], q1[place]];
        let widest = if is_smoothed[place] {
            change + W::from(1)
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
