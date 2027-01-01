//! Write CELT band shapes. The decoder and encoder share
//! budget, pulse cost and integer angle decisions (RFC 6716 section 4.3.4).

use core::f32::consts::FRAC_2_PI;

use super::super::Coefficients;
use super::{Allocation, BIT, Costs, Shape, Share, pulses};
use crate::math::float;
use crate::range::RangeEncoder;

/// Eighths of a bit are charged by codebook size within each band.
/// The next band starts with the actual cost of all symbols so far.
struct Writer<'r, 'data> {
    /// The output frame.
    range: &'r mut RangeEncoder<'data>,

    /// Which codebooks to use.
    band: usize,

    /// Space for shapes in the rest of this frame.
    left: i32,
}

pub(in crate::celt) fn write(
    range: &mut RangeEncoder,
    shape: &Shape,
    allocation: &Allocation,
    values: &Coefficients,
    short: bool,
) {
    let end = range.len() * BIT - i32::from(short) * BIT;
    let blocks = if short { 8 } else { 1 };
    let mut balance = allocation.balance;
    debug_assert!(
        shape.channels == 1 || (allocation.is_dual && allocation.shared == allocation.coded)
    );
    for band in shape.bands.start..allocation.coded {
        let (left, bits) = allocation.budget(shape, band, end, range.used_eighths(), &mut balance);
        let mut writer = Writer { range, band, left };
        for channel in &values[..shape.channels.into()] {
            let part = &channel[shape.place(band)];
            writer.part(
                part,
                shape.size.into(),
                bits / i32::from(shape.channels),
                blocks,
            );
        }
    }
}

impl Writer<'_, '_> {
    /// A codebook is at most 32 bits. Subdivide wider parts at high
    /// rates, allocating more of the budget to the louder half.
    fn part(&mut self, values: &[f32], doubled: i32, bits: i32, blocks: usize) {
        let costs = Costs::new(self.band, doubled);
        if !costs.split(doubled, bits, values.len()) {
            let choice = costs.take(bits, &mut self.left);
            if choice > 0 {
                pulses::write(self.range, values, pulses::pulses(choice));
            }
            return;
        }

        let half = doubled - 1;
        let width = values.len() / 2;
        let (one, other) = values.split_at(width);
        let before = self.range.used_eighths();
        let share = Share::steps(self.band, half, bits, 4, 2 * width - 1)
            .map_or(Share::FIRST, |steps| {
                self.angle(one, other, steps, blocks > 1)
            });
        let cost = self.range.used_eighths() - before;
        self.left -= cost;
        let [first, second] = share.halves(bits - cost, width, half, blocks > 1);
        let blocks = blocks.div_ceil(2);

        // Code the larger budget first. Pass unused bits on to a
        // non-silent half after leaving three bits of margin.
        let left = self.left;
        if first >= second {
            self.part(one, half, first, blocks);
            let more = if share == Share::FIRST {
                0
            } else {
                (first - (left - self.left) - 3 * BIT).max(0)
            };
            self.part(other, half, second + more, blocks);
        } else {
            self.part(other, half, second, blocks);
            let more = if share == Share::SECOND {
                0
            } else {
                (second - (left - self.left) - 3 * BIT).max(0)
            };
            self.part(one, half, first + more, blocks);
        }
    }

    /// Nearest energy angle. The distribution is uniform between blocks
    /// and triangular within one block.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "rounded to one of at most 257 angles"
    )]
    fn angle(&mut self, one: &[f32], other: &[f32], steps: i32, across_time: bool) -> Share {
        let magnitude = |part: &[f32]| libm::sqrtf(part.iter().map(|x| x * x).sum());
        let radians = libm::atan2f(magnitude(other), magnitude(one));
        let step = libm::roundf(radians * FRAC_2_PI * float(steps)) as i32;
        let step = step.clamp(0, steps);
        if across_time {
            self.range
                .number(step.cast_unsigned(), steps.cast_unsigned() + 1);
        } else {
            let all = (steps / 2 + 1).pow(2);
            let size = step.min(steps - step) + 1;
            let at = if step < steps / 2 {
                step * size / 2
            } else {
                all - size * (size + 1) / 2
            };
            self.range.put(
                at.cast_unsigned(),
                (at + size).cast_unsigned(),
                all.cast_unsigned(),
            );
        }
        Share(step * Share::ALL / steps)
    }
}
