//! The filter of a frame, which is stored as frequencies (RFC 6716 sections 4.2.7.5.1 to 4.2.7.5.8).
//!
//! Unlike the coefficients of a filter, frequencies can be blended with those of another one, and a small error in them
//! stays small.

use core::array;
use core::ops::{BitAnd, Shl, Shr};

use super::MOST_PART;
use super::fixed::{high, inverse, limit, low, low_half, root, round, round_product, scale};
use super::tables::{COSINES, Codebook, LSF_EXTRA};
use crate::range::RangeDecoder;

/// The most coefficients of a filter.
pub(super) const MOST_ORDER: usize = 16;

/// The frequencies of a filter in rising order, Q15 of half the sample rate.
#[derive(Clone, Copy, Debug)]
pub(super) struct Lsf {
    /// How many there are, which is even.
    order: usize,

    /// The rest are 0.
    values: [i16; MOST_ORDER],
}

/// A filter that tells what a sample likely is from those before it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Filter {
    /// How many samples it looks at.
    order: usize,

    /// What the last sample counts, and the one before it, and so on, Q12.
    values: [i16; MOST_ORDER],
}

/// The coefficients of a [`Filter`] with more bits, Q17.
struct Precise {
    /// How many there are.
    order: usize,

    /// The rest are 0.
    values: [i32; MOST_ORDER],
}

impl Lsf {
    /// Frequencies with the same distance between all of them, which make a filter that does nothing.
    pub(super) const fn even(order: usize) -> Self {
        let step = if order == MOST_ORDER { 1927 } else { 2978 };
        let mut values = [0; MOST_ORDER];
        let mut value = 0;
        let mut index = 0;
        while index < order {
            value += step;
            values[index] = value;
            index += 1;
        }
        Self { order, values }
    }

    /// How many there are.
    pub(super) const fn order(&self) -> usize {
        self.order
    }

    /// Moves them a quarter of the way to other ones.
    pub(super) fn approach(&mut self, other: &Self) {
        for (value, other) in self.values.iter_mut().zip(&other.values) {
            let distance = i32::from(*other) - i32::from(*value);
            *value += low_half(scale(distance, 16348));
        }
    }

    /// Reads those of a frame.
    pub(super) fn read(range: &mut RangeDecoder, book: &Codebook, is_voiced: bool) -> Self {
        let first = usize::from(range.symbol(&book.first[usize::from(is_voiced)], 8));
        let models = &book.models[first * book.order / 2..];
        // Each byte is for two, and has 3 bits for the likelihoods and 1 for the prediction.
        let model = |index: usize| usize::from(models[index / 2].shr(4 * (index % 2)).bitand(0xF));

        let mut steps = [0; MOST_ORDER];
        for (index, step) in steps[..book.order].iter_mut().enumerate() {
            *step = Self::read_step(range, &book.rest[model(index) / 2]);
        }

        let start = &book.starts[first * book.order..][..book.order];
        let mut values = [0; MOST_ORDER];
        for (value, &start) in values.iter_mut().zip(start) {
            *value = i16::from(start) * 128;
        }
        let mut lsf = Self {
            order: book.order,
            values,
        };
        let weights = lsf.weights();
        // How far the frequency is from the start, Q10. The higher ones tell what the lower ones likely are.
        let mut distance = 0;
        for index in (0..book.order).rev() {
            // The highest has none above it.
            let prediction = book.predictions[model(index) % 2].get(index);
            let expected = (distance * i32::from(prediction.copied().unwrap_or(0))).shr(8_u32);
            // Steps are a little nearer to 0 than they say, as small ones are more likely.
            let step = steps[index] * 1024 - 102 * steps[index].signum();
            distance = expected + scale(step, book.step);

            let value = i32::from(lsf.values[index]) + distance * 16384 / weights[index];
            lsf.values[index] = limit(value.max(0));
        }
        lsf.keep_apart(book.gaps);
        lsf
    }

    /// How many steps a frequency is from the start, from -10 to 10.
    fn read_step(range: &mut RangeDecoder, after: &[u8]) -> i32 {
        match range.symbol(after, 8) {
            0 => -4 - i32::from(range.symbol(&LSF_EXTRA, 8)),
            8 => 4 + i32::from(range.symbol(&LSF_EXTRA, 8)),
            step => i32::from(step) - 4,
        }
    }

    /// How much finer the steps of each frequency are, Q9. Those near others need it more.
    fn weights(&self) -> [i32; MOST_ORDER] {
        const ONE: i32 = 1 << 15;

        let value = |index: usize| i32::from(self.values[index]);
        array::from_fn(|index| {
            if index >= self.order {
                return 1;
            }
            let below = if index == 0 { 0 } else { value(index - 1) };
            let above = if index + 1 == self.order {
                ONE
            } else {
                value(index + 1)
            };
            let near = |distance: i32| 4 * ONE / distance.max(1);
            let weight = near(value(index) - below) + near(above - value(index));
            root(weight.min(i16::MAX.into()).shl(16_u32))
        })
    }

    /// Moves frequencies that are too close to each other or to the ends, by as little as it can (section 4.2.7.5.4).
    fn keep_apart(&mut self, gaps: &[i16]) {
        const MOST_ROUNDS: usize = 20;
        const END: i32 = 1 << 15;

        let last = self.order;
        let gap = |index: usize| i32::from(gaps[index]);
        let values = &mut self.values[..last];
        for _ in 0..MOST_ROUNDS {
            let room = |index: &usize| {
                let below = index
                    .checked_sub(1)
                    .map_or(0, |below| i32::from(values[below]));
                let above = values.get(*index).map_or(END, |value| i32::from(*value));
                above - below - gap(*index)
            };
            let Some(worst) = (0..=last).min_by_key(room) else {
                return;
            };
            if room(&worst) >= 0 {
                return;
            }
            if worst == 0 {
                values[0] = gaps[0];
            } else if worst == last {
                values[last - 1] = limit(END - gap(last));
            } else {
                // Both keep their center, if that leaves enough for all others.
                let half = gap(worst).shr(1_u32);
                let lowest = (0..worst).map(gap).sum::<i32>() + half;
                let highest = END - (worst + 1..=last).map(gap).sum::<i32>() - half;
                let center = round(i32::from(values[worst - 1]) + i32::from(values[worst]), 1);
                values[worst - 1] = limit(center.clamp(lowest, highest) - half);
                values[worst] = values[worst - 1] + gaps[worst];
            }
        }

        // That did not end, so each one makes room for those before it, and then for those after it.
        values.sort_unstable();
        let mut lowest = 0_i16;
        for (value, gap) in values.iter_mut().zip(gaps) {
            lowest = lowest.saturating_add(*gap);
            *value = lowest.max(*value);
            lowest = *value;
        }
        let mut highest = END;
        for (value, gap) in values.iter_mut().zip(&gaps[1..]).rev() {
            highest -= i32::from(*gap);
            *value = limit(highest.min((*value).into()));
            highest = (*value).into();
        }
    }

    /// Those at this many quarters of the way from the ones before.
    pub(super) fn blend(&self, before: &Self, quarters: u8) -> Self {
        let mut blended = *self;
        for (value, before) in blended.values.iter_mut().zip(&before.values) {
            let distance = i32::from(*value) - i32::from(*before);
            *value = before + low_half((i32::from(quarters) * distance).shr(2_u32));
        }
        blended
    }

    /// The filter that has these frequencies.
    pub(super) fn filter(&self) -> Filter {
        /// In which order the frequencies are used, so that errors stay small.
        const NARROW: [usize; 10] = [0, 9, 6, 3, 4, 5, 8, 1, 2, 7];
        const WIDE: [usize; 16] = [0, 15, 8, 7, 4, 11, 12, 3, 2, 13, 10, 5, 6, 9, 14, 1];

        let places: &[usize] = if self.order == 16 { &WIDE } else { &NARROW };
        let mut cosines = [0; MOST_ORDER];
        for (value, &place) in self.values.iter().zip(places) {
            let [start, part] = value.to_be_bytes().map(usize::from);
            let [one, next] = [COSINES[start], COSINES[start + 1]].map(i32::from);
            let part = i32::try_from(part).unwrap_or_default();
            cosines[place] = round(one * 256 + (next - one) * part, 4);
        }
        let half = self.order / 2;
        let [even, odd] = [0, 1].map(|first| polynomial(&cosines[first..], half));
        let mut values = [0; MOST_ORDER];
        for index in 0..half {
            let sum = even[index + 1] + even[index];
            let difference = odd[index + 1] - odd[index];
            values[index] = -difference - sum;
            values[self.order - index - 1] = difference - sum;
        }
        Precise {
            order: self.order,
            values,
        }
        .limited()
    }
}

/// The product of 1 - c x + x² for every other one of these, which are cosines times 2, for `half` of them in all. It
/// is the same from both ends, so this is only the first half. Q16.
fn polynomial(cosines: &[i32], half: usize) -> [i32; MOST_ORDER / 2 + 1] {
    let mut out = [0; MOST_ORDER / 2 + 1];
    out[0] = 1 << 16;
    out[1] = -cosines[0];
    for end in 1..half {
        let cosine = cosines[2 * end];
        let part = |value: i32| low(round_product(cosine, value, 16));
        out[end + 1] = 2 * out[end - 1] - part(out[end]);
        for index in (2..=end).rev() {
            out[index] += out[index - 2] - part(out[index - 1]);
        }
        out[1] -= cosine;
    }
    out
}

impl Precise {
    /// The filter with fewer bits. It is damped until it fits and is stable (sections 4.2.7.5.7 and 4.2.7.5.8).
    fn limited(mut self) -> Filter {
        const MOST_ROUNDS: usize = 10;
        const MOST: i32 = i16::MAX as i32;

        let mut fits = false;
        for _ in 0..MOST_ROUNDS {
            let mut largest = 0;
            let mut place = 1;
            for (index, value) in (1..).zip(&self.values) {
                if value.wrapping_abs() > largest {
                    largest = value.wrapping_abs();
                    place = index;
                }
            }
            let largest = round(largest, 5).min(163_838);
            fits = largest <= MOST;
            if fits {
                break;
            }
            let excess = (largest - MOST).shl(14_u32);
            self.damp(65470 - excess / (largest * place).shr(2_u32));
        }
        let mut filter = self.rounded();
        if !fits {
            self.values = filter.values.map(|value| i32::from(value) * 32);
        }

        for step in 1..=16 {
            if filter.inverse_gain() > 0 {
                break;
            }
            self.damp((1 << 16) - 1_i32.shl(step));
            filter = self.rounded();
        }
        filter
    }

    /// Each coefficient becomes smaller by this factor once more than the one before it, Q16.
    fn damp(&mut self, factor: i32) {
        let mut power = factor;
        for value in &mut self.values[..self.order] {
            *value = scale(*value, power);
            power += round(power * (factor - (1 << 16)), 16);
        }
    }

    fn rounded(&self) -> Filter {
        Filter {
            order: self.order,
            values: self.values.map(|value| limit(round(value, 5))),
        }
    }
}

impl Filter {
    /// Expects nothing.
    pub(super) const OFF: Self = Self {
        order: 0,
        values: [0; MOST_ORDER],
    };

    /// By how much the energy of what goes in is less than that of what comes out, Q30. It is 0 if that may grow without
    /// limits. To be sure, this is so by some margin.
    pub(super) fn inverse_gain(&self) -> i32 {
        /// 0.99975 in Q24.
        const MOST: i32 = 16_773_022;
        /// One 10,000th in Q30.
        const LEAST_GAIN: i32 = 107_374;

        if self.values.iter().copied().map(i32::from).sum::<i32>() >= 4096 {
            return 0;
        }
        // Takes off one coefficient after the other, and tells what the others were without it, Q24.
        let mut values = self.values.map(|value| i32::from(value) * 4096);
        let mut gain = 1 << 30;
        for last in (0..self.order).rev() {
            if values[last].abs() > MOST {
                return 0;
            }
            let reflection = -(values[last] * 128);
            let kept = (1 << 30) - high(reflection, reflection);
            gain = high(gain, kept).shl(2_u32);

            let bits = 32 - kept.leading_zeros();
            let factor = inverse(kept, bits.cast_signed() + 30);
            let old = values;
            for (index, value) in values[..last].iter_mut().enumerate() {
                let other = low(round_product(old[last - 1 - index], reflection, 31));
                let part = round_product(old[index].saturating_sub(other), factor, bits);
                let Ok(part) = part.try_into() else {
                    return 0;
                };
                *value = part;
            }
        }
        if gain < LEAST_GAIN { 0 } else { gain }
    }

    /// Makes each coefficient smaller by this factor once more than the one before it, Q16.
    pub(super) fn damp(&mut self, factor: i32) {
        let mut power = factor;
        for value in &mut self.values[..self.order] {
            *value = low_half(round(power * i32::from(*value), 16));
            power += round(power * (factor - (1 << 16)), 16);
        }
    }

    /// Makes up to 5 ms of sound: adds what the filter expects to `values`, Q14, and applies the gain, Q16. `last` has the
    /// last samples before the gain.
    pub(super) fn run(
        &self,
        last: &mut [i32; MOST_ORDER],
        values: &[i32],
        gain: i32,
        out: &mut [i16],
    ) {
        const MIN: i32 = i32::MIN / 16;
        const MAX: i32 = i32::MAX / 16;

        let mut all = [0; MOST_ORDER + MOST_PART];
        all[..MOST_ORDER].copy_from_slice(last);
        for (index, (value, out)) in (MOST_ORDER..).zip(values.iter().zip(&mut *out)) {
            let expected = self.expect(&all[..index]);
            // Only damaged frames get that far. The code in RFC 6716 has an overflow there, so this is as in libopus.
            all[index] = value.saturating_add(expected.clamp(MIN, MAX) * 16);
            *out = limit(round(scale(all[index], gain.shr(6_u32)), 8));
        }
        last.copy_from_slice(&all[out.len()..][..MOST_ORDER]);
    }

    /// How many samples it looks at.
    pub(super) const fn order(&self) -> usize {
        self.order
    }

    /// What it expects after these samples, of which it looks at the last. The result has 4 bits less after the point.
    fn expect(&self, before: &[i32]) -> i32 {
        let values = &self.values[..self.order];
        // Half of the order, as each product is rounded down.
        let start = if self.order == 16 { 8 } else { 5 };
        let products = before.iter().rev().zip(values);
        products.fold(start, |sum: i32, (sample, value)| {
            sum.wrapping_add(scale(*sample, (*value).into()))
        })
    }

    /// What is left of each sample if what the filter expects is taken off. The first ones only have something before
    /// them, and are left out.
    pub(super) fn residual(&self, samples: &[i16]) -> impl DoubleEndedIterator<Item = i16> {
        samples.windows(self.order + 1).map(|window| {
            let mut rest = 0_i32;
            let (sample, before) = window.split_last().unwrap_or((&0, &[]));
            for (before, value) in before.iter().rev().zip(&self.values) {
                rest = rest.wrapping_sub(i32::from(*before) * i32::from(*value));
            }
            limit(round(rest.wrapping_add(i32::from(*sample) * 4096), 12))
        })
    }
}
