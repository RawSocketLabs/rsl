//! Chooses how to store how far samples are from what was predicted (section 9.2.7), and does so.

use core::ops::{BitXor, Shl, Shr};

use super::output::Output;

/// How the numbers are split into partitions, and how each of those is stored.
#[derive(Clone, Debug)]
pub(super) struct Partitions {
    /// There are two to the power of this many.
    log: u32,

    /// How many low bits the codes of each partition have.
    low: [u8; Self::MOST],

    /// How many bits a parameter takes.
    parameter_bits: u32,

    /// How many bits all of it takes: only about that many until [`settle`](Self::settle) counts them.
    pub(super) bits: u64,

    /// About how many it would take if there was only one.
    pub(super) whole: u64,
}

impl Partitions {
    /// The most that the streamable subset allows (section 7).
    const MOST_LOG: u32 = 8;

    const MOST: usize = 1 << Self::MOST_LOG;

    /// The ones that take the fewest bits for `residual`, or nearly so. As `order` samples are stored apart from it,
    /// the first partition is shorter by that.
    ///
    /// `depth` is how many bits a sample of the stream has. As some decoders don't know any others, those of up to
    /// 16 bits get parameters of four bits (appendix C.3). No partition is stored without codes (appendix C.4).
    pub(super) fn best(residual: &[i32], order: usize, depth: u8) -> Self {
        let count = residual.len() + order;
        let log = (0..=Self::MOST_LOG)
            .rev()
            .find(|&log| count.is_multiple_of(1 << log) && count.shr(log) > order)
            .unwrap_or(0);
        let most_low = Self::most_low(depth);

        // What the numbers of each partition add up to, first with as many as there can be.
        let mut sums = [0_u64; Self::MOST];
        for (sum, part) in sums.iter_mut().zip(Parts::new(residual, order, log)) {
            *sum = part.iter().map(|&value| u64::from(fold(value))).sum();
        }
        let mut best = Self {
            log,
            low: [0; Self::MOST],
            parameter_bits: 4,
            bits: u64::MAX,
            whole: 0,
        };
        for log in (0..=log).rev() {
            let each = count.shr(log) as u64;
            let mut low = [0; Self::MOST];
            let mut bits = 0;
            for (index, (low, &sum)) in low.iter_mut().zip(&sums[..1 << log]).enumerate() {
                let values = each - if index == 0 { order as u64 } else { 0 };
                let (best, size) = Self::estimate(values, sum, most_low);
                *low = best;
                bits += size + 4;
            }
            if bits < best.bits {
                (best.log, best.low, best.bits) = (log, low, bits);
            }
            best.whole = bits;
            for index in 0..(1_usize << log) / 2 {
                sums[index] = sums[2 * index] + sums[2 * index + 1];
            }
        }
        best.bits += 6;
        best.whole += 6;
        best
    }

    /// About how many bits values that add up to `sum` take in one partition.
    pub(super) fn whole(values: u64, sum: u64, depth: u8) -> u64 {
        let (_, size) = Self::estimate(values, sum, Self::most_low(depth));
        size + 4 + 6
    }

    /// The most low bits that codes can have. The highest parameter means that there are no codes.
    const fn most_low(depth: u8) -> u8 {
        if depth > 16 { 30 } else { 14 }
    }

    /// The best number of low bits for values that add up to `sum`, and about how many bits they take with it.
    fn estimate(values: u64, sum: u64, most: u8) -> (u8, u64) {
        let size = |low: u8| {
            // On average, the low bits that a code leaves out of the sum are half of what they can be.
            let left_out = values * (1_u64.shl(low) - 1) / 2;
            values * (u64::from(low) + 1) + sum.saturating_sub(left_out).shr(low)
        };
        let mean = sum / values.max(1);
        #[expect(clippy::cast_possible_truncation, reason = "it is below 64")]
        let near = mean.checked_ilog2().unwrap_or(0) as u8;
        (near.saturating_sub(1)..=near + 1)
            .map(|low| low.min(most))
            .map(|low| (low, size(low)))
            .min_by_key(|&(_, size)| size)
            .expect("invariant: there are two at least")
    }

    /// Counts how many bits it takes for sure, and whether one low bit more or less is better.
    pub(super) fn settle(&mut self, residual: &[i32], order: usize, depth: u8) {
        let most = Self::most_low(depth);
        let mut bits = 0;
        for (low, part) in self
            .low
            .iter_mut()
            .zip(Parts::new(residual, order, self.log))
        {
            let size = |low: u8| {
                let zeros: u64 = part
                    .iter()
                    .map(|&value| u64::from(fold(value).shr(u32::from(low))))
                    .sum();
                zeros + part.len() as u64 * (u64::from(low) + 1)
            };
            let (best, size) = (low.saturating_sub(1)..=(*low + 1).min(most))
                .map(|low| (low, size(low)))
                .min_by_key(|&(_, size)| size)
                .expect("invariant: there is one at least");
            *low = best;
            bits += size;
        }
        let used = &self.low[..1 << self.log];
        self.parameter_bits = if used.iter().any(|&low| low > 14) {
            5
        } else {
            4
        };
        self.bits = 2 + 4 + u64::from(self.parameter_bits).shl(self.log) + bits;
    }

    pub(super) fn write(&self, residual: &[i32], order: usize, output: &mut Output<'_>) {
        output.put(u64::from(self.parameter_bits == 5), 2);
        output.put(u64::from(self.log), 4);
        for (&low, part) in self.low.iter().zip(Parts::new(residual, order, self.log)) {
            output.put(u64::from(low), self.parameter_bits);
            for &value in part {
                output.put_rice(fold(value), u32::from(low));
            }
        }
    }
}

/// The partitions of a residual, of which there are two to the power of some number.
struct Parts<'a> {
    left: &'a [i32],

    /// How many partitions there still are.
    count: usize,

    /// How many numbers are in each but the first.
    each: usize,

    /// How many are in the next.
    next: usize,
}

impl<'a> Parts<'a> {
    const fn new(residual: &'a [i32], order: usize, log: u32) -> Self {
        let each = (residual.len() + order) >> log;
        Self {
            left: residual,
            count: 1 << log,
            each,
            next: each - order,
        }
    }
}

impl<'a> Iterator for Parts<'a> {
    type Item = &'a [i32];

    fn next(&mut self) -> Option<Self::Item> {
        self.count = self.count.checked_sub(1)?;
        let (part, left) = self.left.split_at(self.next);
        (self.left, self.next) = (left, self.each);
        Some(part)
    }
}

/// 0, -1, 1, -2, 2 and so on become 0, 1, 2, 3, 4.
#[inline]
fn fold(value: i32) -> u32 {
    value.shl(1_u32).bitxor(value.shr(31_u32)).cast_unsigned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parameter of four bits that is 15, and the one of five that is 31, say that there are no codes.
    #[test]
    fn no_parameter_is_the_one_for_no_codes() {
        let loud = [i32::MAX, -i32::MAX].repeat(2048);
        for (depth, most, parameter_bits) in [(8, 14, 4), (16, 14, 4), (17, 30, 5), (32, 30, 5)] {
            let mut partitions = Partitions::best(&loud, 0, depth);
            partitions.settle(&loud, 0, depth);
            assert_eq!(partitions.low[0], most, "{depth} bits");
            assert_eq!(partitions.parameter_bits, parameter_bits, "{depth} bits");
        }
    }
}
