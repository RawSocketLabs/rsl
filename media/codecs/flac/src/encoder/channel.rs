//! Chooses how to store one channel of a frame (section 9.2), and does so.

use alloc::vec::Vec;
use core::mem;

use super::linear::Window;
use super::output::Output;
use super::partitions::Partitions;
use crate::predictor::Predictor;
use crate::subframe::Sample;

/// One channel of a frame, or the mean or the difference of two.
///
/// Use one again and again, and its memory is too.
#[derive(Clone, Debug, Default)]
pub(super) struct Channel<T> {
    /// The samples, without the bits that are zero in all of them.
    samples: Vec<T>,

    /// How many bits each of `samples` has.
    depth: u32,

    /// How many bits are left out of each.
    wasted: u32,

    coding: Coding,

    /// How far samples are from what `coding` predicts.
    residual: Vec<i32>,

    /// The same of another predictor, which may be better.
    other: Vec<i32>,

    /// How many bits the channel takes.
    pub(super) bits: u64,
}

/// How the samples are stored (table 19).
#[derive(Clone, Debug, Default)]
#[expect(
    clippy::large_enum_variant,
    reason = "there are eight at most, and nearly all are of the large kind"
)]
enum Coding {
    /// All are the same.
    Constant,

    /// As they are.
    #[default]
    Verbatim,

    /// As the differences from what is predicted.
    Predicted(Predictor, Partitions),
}

impl<T: Sample> Channel<T> {
    /// The header, without the bits that are left out.
    const HEADER_BITS: u64 = 8;

    /// Takes these samples in place of the ones before.
    pub(super) fn load(&mut self, samples: impl Iterator<Item = T>) {
        self.samples.clear();
        self.samples.extend(samples);
    }

    /// Takes what `combine` makes of each sample of two channels.
    pub(super) fn combine(&mut self, left: &Self, right: &Self, combine: impl Fn(i64, i64) -> i64) {
        let pairs = left.samples.iter().zip(&right.samples);
        self.load(pairs.map(|(&left, &right)| T::of(combine(left.into(), right.into()))));
    }

    /// Finds how to store `samples`, each of which has `depth` bits, in few bits. `depth_of_stream` is how many the
    /// samples of the stream have, which is one less if these are differences.
    pub(super) fn plan(
        &mut self,
        depth: u32,
        depth_of_stream: u8,
        window: &Window,
        space: &mut Vec<f64>,
    ) {
        let first = self.samples.first().map_or(0, |&sample| sample.into());
        if self.samples.iter().all(|&sample| sample.into() == first) {
            (self.depth, self.wasted) = (depth, 0);
            self.coding = Coding::Constant;
            self.bits = Self::HEADER_BITS + u64::from(depth);
            return;
        }
        self.waste();
        self.depth = depth - self.wasted;
        self.coding = Coding::Verbatim;
        let start = Self::HEADER_BITS + u64::from(self.wasted);
        self.bits = start + self.samples.len() as u64 * u64::from(self.depth);

        let precision = Self::precision(depth_of_stream);
        let found = window.predictor(&self.samples, self.depth, precision, space);
        let whole = found.map(|found| self.try_predictor(found, start, depth_of_stream));

        // One that need not be stored is seldom better, and what it is off by in all tells that.
        let (order, sum) = self.fixed_order();
        let values = self.samples.len().saturating_sub(order) as u64;
        let size = Partitions::whole(values, sum, depth_of_stream)
            + start
            + order as u64 * u64::from(self.depth);
        if whole.flatten().is_none_or(|whole| size < whole) {
            self.try_predictor(Predictor::fixed(order), start, depth_of_stream);
        }
        self.settle(depth_of_stream);
    }

    /// Leaves out the lowest bits that are zero in all samples.
    fn waste(&mut self) {
        let all = self
            .samples
            .iter()
            .fold(0, |all, &sample| all | sample.into());
        self.wasted = all.trailing_zeros();
        if self.wasted > 0 {
            for sample in &mut self.samples {
                *sample = T::of((*sample).into() >> self.wasted);
            }
        }
    }

    /// The order of the fixed predictor that is off by the least in all, and about how much that is as numbers that are
    /// never negative.
    fn fixed_order(&self) -> (usize, u64) {
        let mut sums = [0_u64; 5];
        for part in self.samples.array_windows::<5>() {
            let [fourth, third, second, before, sample] = part.map(Into::into);
            let off = [
                sample,
                sample - before,
                sample - 2 * before + second,
                sample - 3 * before + 3 * second - third,
                sample - 4 * before + 6 * second - 4 * third + fourth,
            ];
            for (sum, off) in sums.iter_mut().zip(off) {
                *sum += off.unsigned_abs();
            }
        }
        let orders = sums.into_iter().enumerate();
        orders
            .min_by_key(|&(_, sum)| sum)
            .map_or((0, 0), |(order, sum)| (order, sum.saturating_mul(2)))
    }

    /// How many bits a factor has.
    ///
    /// Up to 16 bits a sample, 12 are enough for sums to fit into 32 bits, which some decoders are faster with. More
    /// would save next to nothing there. For others, the most there can be make files 2% smaller.
    const fn precision(depth_of_stream: u8) -> u32 {
        if depth_of_stream > 16 { 15 } else { 12 }
    }

    /// Uses the predictor if the channel probably takes fewer bits with it. Gives about how many it would take in one
    /// partition.
    fn try_predictor(
        &mut self,
        predictor: Predictor,
        start: u64,
        depth_of_stream: u8,
    ) -> Option<u64> {
        let order = predictor.order();
        if order >= self.samples.len()
            || !predictor.residual(&self.samples, self.depth, &mut self.other)
        {
            return None;
        }
        let partitions = Partitions::best(&self.other, order, depth_of_stream);
        let apart = start + order as u64 * u64::from(self.depth) + predictor.stored_bits();
        let (bits, whole) = (apart + partitions.bits, apart + partitions.whole);
        if bits < self.bits {
            self.bits = bits;
            self.coding = Coding::Predicted(predictor, partitions);
            mem::swap(&mut self.residual, &mut self.other);
        }
        Some(whole)
    }

    /// Counts how many bits it takes for sure, which until now were estimated.
    fn settle(&mut self, depth_of_stream: u8) {
        let start = Self::HEADER_BITS + u64::from(self.wasted);
        let verbatim = start + self.samples.len() as u64 * u64::from(self.depth);
        if let Coding::Predicted(predictor, partitions) = &mut self.coding {
            partitions.settle(&self.residual, predictor.order(), depth_of_stream);
            self.bits = start
                + predictor.order() as u64 * u64::from(self.depth)
                + predictor.stored_bits()
                + partitions.bits;
            if self.bits > verbatim {
                (self.coding, self.bits) = (Coding::Verbatim, verbatim);
            }
        }
    }

    pub(super) fn write(&self, output: &mut Output<'_>) {
        let (code, stored) = match &self.coding {
            Coding::Constant => (0, 1),
            Coding::Verbatim => (1, self.samples.len()),
            Coding::Predicted(predictor, _) => (predictor.code(), predictor.order()),
        };
        // The first bit is always 0.
        output.put(code, 7);
        output.put(u64::from(self.wasted > 0), 1);
        if let Some(zeros) = self.wasted.checked_sub(1) {
            output.put_zeros(zeros);
        }
        for &sample in &self.samples[..stored] {
            output.put_signed(sample.into(), self.depth);
        }
        if let Coding::Predicted(predictor, partitions) = &self.coding {
            predictor.write(output);
            partitions.write(&self.residual, predictor.order(), output);
        }
    }
}
