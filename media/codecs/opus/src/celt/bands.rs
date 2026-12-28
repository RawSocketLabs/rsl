//! The shape of each band (RFC 6716 section 4.3.4), and what stands in for one that has no bits.

use core::f32::consts::{FRAC_1_SQRT_2, SQRT_2};
use core::ops::{BitAnd, BitOr, BitOrAssign, Range, Shl, Shr, ShrAssign};

use super::allocation::{Allocation, BIT};
use super::energy::Levels;
use super::pulses::{self, Costs};
use super::tables::{BANDS, LOG_WIDTHS};
use super::{MOST_CHANNELS, MOST_SAMPLES, Shape};
use crate::math::{float, normalise, scale};
use crate::range::RangeDecoder;

/// The most values that a band has.
pub(super) const MOST_VALUES: usize = 176;

/// How much pulses are spread over a band.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Spread {
    None,
    Light,
    Normal,
    Aggressive,
}

/// How bands are stored, but for the bits that each gets.
#[derive(Clone, Debug)]
pub(super) struct Layout {
    /// How much the pulses of all bands are spread.
    pub(super) spread: Spread,

    /// How many blocks of 2.5 ms the frame is split into, if it is.
    pub(super) blocks: usize,

    /// For each band, how often it is split into twice as many shorter blocks (negative) or combined into half as many
    /// longer ones.
    pub(super) splits: [i8; BANDS],
}

/// The coefficients of a frame, of which each band has an energy of 1.
pub(super) struct Shapes {
    /// Those of each channel, one band after another.
    pub(super) values: [[f32; MOST_SAMPLES]; MOST_CHANNELS],

    /// In which blocks each band has anything, with the first block in the lowest bit.
    pub(super) hits: [[u32; MOST_CHANNELS]; BANDS],
}

/// Reads the shapes of a frame.
struct Reader<'r, 'a> {
    /// What is left of the frame.
    range: &'r mut RangeDecoder<'a>,

    /// For the noise in bands without bits.
    random: &'r mut Random,

    /// From [`Layout::spread`].
    spread: Spread,

    /// The band that is read.
    band: usize,

    /// Its place in [`Layout::splits`].
    split: i8,

    /// Whether the channels have a single shape for it.
    is_shared: bool,

    /// How many eighths of a bit are left for the shapes of this band and those that follow.
    left: i32,
}

/// Random numbers, as good as they need to be.
#[derive(Clone, Copy, Debug)]
pub(super) struct Random(pub(super) u32);

/// A band, or a part of one, that is to be read.
#[derive(Clone, Copy)]
struct Part<'v> {
    /// How many eighths of a bit it can have.
    bits: i32,

    /// How many blocks its values are from.
    blocks: usize,

    /// How often it is twice as wide as the band is in a block of 2.5 ms. -1 if it is half as wide.
    doubled: i32,

    /// The square root of the energy that it is to have.
    gain: f32,

    /// What to use if there are no bits for a shape. Without it, that is noise.
    source: Option<&'v [f32]>,

    /// In which blocks the source has anything.
    fill: u32,
}

/// How the energy of a part is shared by its halves, or that of a band by what two channels have in common and what
/// they differ by. From 0 for [`Share::FIRST`] to [`Share::ALL`] for [`Share::SECOND`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Share(i32);

/// Which shares are more likely than others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Odds {
    /// None are.
    Same,

    /// Those that give the first more, by three to one.
    First,

    /// Those that are more even.
    Even,
}

impl Random {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0
    }

    /// Fills a band with noise.
    pub(super) fn fill(&mut self, values: &mut [f32]) {
        for value in values {
            *value = float(self.next().cast_signed().shr(20));
        }
    }

    /// The value, or its negative.
    fn sign(&mut self, value: f32) -> f32 {
        if self.next().bitand(0x8000) == 0 {
            -value
        } else {
            value
        }
    }
}

impl Spread {
    /// Bands with few pulses for each value are spread the more the lower this is.
    pub(super) const fn factor(self) -> Option<usize> {
        match self {
            Self::None => None,
            Self::Light => Some(15),
            Self::Normal => Some(10),
            Self::Aggressive => Some(5),
        }
    }
}

impl Shapes {
    /// Reads all of them. `end` is how many eighths of a bit there are from the start of the frame until their end.
    pub(super) fn read(
        range: &mut RangeDecoder,
        shape: &Shape,
        layout: &Layout,
        allocation: &Allocation,
        end: i32,
        random: &mut Random,
    ) -> Self {
        let mut shapes = Self {
            values: [[0.0; MOST_SAMPLES]; MOST_CHANNELS],
            hits: [[0; MOST_CHANNELS]; BANDS],
        };
        let mut sources = Sources::new();
        let mut balance = allocation.balance;
        for band in shape.bands.clone() {
            let used = range.used_eighths();
            if band != shape.bands.start {
                balance -= used;
            }
            let left = end - used - 1;
            let mut bits = 0;
            if band < allocation.coded {
                // What bands did not use is for the next three.
                let sharers = i32::try_from(allocation.coded - band).unwrap_or(3).min(3);
                let bits_here = allocation.shapes[band] + balance / sharers;
                bits = bits_here.min(left + 1).clamp(0, 16383);
            }
            balance += allocation.shapes[band] + used;

            sources.advance(shape, band);
            let is_dual = allocation.is_dual && band < allocation.shared;
            if allocation.is_dual && band == allocation.shared {
                sources.mix(shape, band);
            }
            let mut reader = Reader {
                range: &mut *range,
                random,
                spread: layout.spread,
                band,
                split: layout.splits[band],
                is_shared: band >= allocation.shared,
                left,
            };
            let whole = Part {
                bits,
                blocks: layout.blocks,
                doubled: shape.size.into(),
                gain: 1.0,
                source: None,
                fill: 0,
            };
            shapes.read_band(&mut reader, shape, &mut sources, whole, is_dual);
            sources.had_many_bits = bits > BIT * shape.width(band);
        }
        shapes
    }

    /// Reads the band that `reader` is at.
    fn read_band(
        &mut self,
        reader: &mut Reader,
        shape: &Shape,
        sources: &mut Sources,
        whole: Part,
        is_dual: bool,
    ) {
        let band = reader.band;
        let place = shape.place(band);
        let width = place.len();
        // Without blocks, noise stands in for bands that are to be spread the most.
        let is_noise =
            reader.spread == Spread::Aggressive && whole.blocks == 1 && reader.split >= 0;
        let from = if is_noise {
            None
        } else {
            sources.place(shape, band)
        };
        let fills = from
            .as_ref()
            .map_or([1_u32.shl(whole.blocks) - 1; 2], |from| {
                sources.fills(shape, band, from, &self.hits)
            });
        // The end of a source can be where the band itself goes.
        let mut kept = [[0.0; MOST_VALUES]; MOST_CHANNELS];
        let mut parts = [whole; MOST_CHANNELS];
        for (channel, (part, kept)) in parts.iter_mut().zip(&mut kept).enumerate() {
            part.fill = fills[channel];
            part.source = from.clone().map(|from| {
                let kept = &mut kept[..width];
                kept.copy_from_slice(&sources.values[channel][from]);
                &*kept
            });
        }

        let [one, other] = &mut self.values;
        let (one, other) = (&mut one[place.clone()], &mut other[place.clone()]);
        let [out, other_out] = &mut sources.values;
        let (out, other_out) = (&mut out[place.clone()], &mut other_out[place]);
        let [mut first, mut second] = parts;
        self.hits[band] = if is_dual {
            first.bits /= 2;
            second.bits /= 2;
            let hits = [reader.single(one, first), reader.single(other, second)];
            keep(out, one);
            keep(other_out, other);
            hits
        } else {
            first.fill.bitor_assign(second.fill);
            let hits = if shape.channels == 2 {
                reader.pair(one, other, first, out)
            } else {
                let hits = reader.single(one, first);
                keep(out, one);
                hits
            };
            [hits; MOST_CHANNELS]
        };
    }

    /// Fills blocks of short sounds that have nothing in a band with a little noise, so that they are not much quieter
    /// than what is before them (section 4.3.5). `levels` are those of this frame, and `last` of the two before it.
    pub(super) fn fill_holes(
        &mut self,
        shape: &Shape,
        allocation: &Allocation,
        levels: &Levels,
        last: &[Levels; 2],
        random: &mut Random,
    ) {
        let blocks = 1_usize.shl(shape.size);
        for band in shape.bands.clone() {
            let place = shape.place(band);
            let depth = (1 + allocation.shapes[band]) / shape.width(band);
            let most = 0.5 * libm::exp2f(-0.125 * float(depth));
            let each = 1.0 / libm::sqrtf(float(shape.width(band)));
            for channel in 0..shape.channels.into() {
                let of_last = last.each_ref().map(|levels| {
                    if shape.channels == 1 {
                        levels.highest()[band]
                    } else {
                        levels.0[channel][band]
                    }
                });
                let louder = levels.0[channel][band] - of_last[0].min(of_last[1]);
                let mut noise = 2.0 * libm::exp2f(-louder.max(0.0));
                if shape.size == 3 {
                    noise *= SQRT_2;
                }
                let noise = noise.min(most) * each;
                let values = &mut self.values[channel][place.clone()];
                let mut is_changed = false;
                for block in 0..blocks {
                    if self.hits[band][channel].shr(block).bitand(1) == 0 {
                        for value in values.iter_mut().skip(block).step_by(blocks) {
                            *value = random.sign(noise);
                        }
                        is_changed = true;
                    }
                }
                if is_changed {
                    normalise(values, 1.0);
                }
            }
        }
    }
}

/// What bands without bits are copied from.
struct Sources {
    /// What was read of each channel, louder by the square root of the width of the band. What the channels have in
    /// common is in the first.
    values: [[f32; MOST_SAMPLES]; MOST_CHANNELS],

    /// The best place to copy from ends where this band starts.
    end: Option<usize>,

    /// Whether the last band had enough bits to be a good source.
    had_many_bits: bool,
}

impl Sources {
    const fn new() -> Self {
        Self {
            values: [[0.0; MOST_SAMPLES]; MOST_CHANNELS],
            end: None,
            had_many_bits: true,
        }
    }

    /// Finds the best place to copy this band from.
    fn advance(&mut self, shape: &Shape, band: usize) {
        let place = shape.place(band);
        let first = shape.bands.start;
        let start = shape.place(first).start;
        let is_second = band == first + 1;
        let is_enough = place.start >= start + place.len() || is_second;
        if is_enough && (self.had_many_bits || self.end.is_none()) {
            self.end = Some(band);
        }
        if is_second {
            // If it is wider than the first, some of that is there twice (RFC 8251 section 9).
            let missing = place.len() - shape.place(first).len();
            for values in &mut self.values {
                values.copy_within(place.start - missing..place.start, place.start);
            }
        }
    }

    /// Where to copy this band from. Nothing is there twice within a band, if there is enough.
    fn place(&self, shape: &Shape, band: usize) -> Option<Range<usize>> {
        let width = shape.place(band).len();
        let start = shape.place(shape.bands.start).start;
        self.end.map(|end| {
            let from = shape.place(end).start.saturating_sub(width).max(start);
            from..from + width
        })
    }

    /// In which blocks of each channel there is anything in the bands at that place. `hits` tells it for all bands
    /// before this one.
    fn fills(
        &self,
        shape: &Shape,
        band: usize,
        from: &Range<usize>,
        hits: &[[u32; MOST_CHANNELS]],
    ) -> [u32; MOST_CHANNELS] {
        let end = self.end.unwrap_or(band);
        let starts_before = |&other: &usize| shape.place(other).start <= from.start;
        let first = (0..end).rfind(starts_before).unwrap_or(0);
        let is_within = |&other: &usize| other < end || shape.place(other).start < from.end;
        let mut fills = [0; MOST_CHANNELS];
        for other in (first..band).take_while(is_within) {
            for (fill, hits) in fills.iter_mut().zip(hits[other]) {
                fill.bitor_assign(hits);
            }
        }
        fills
    }

    /// From this band on, both channels have the same source.
    fn mix(&mut self, shape: &Shape, band: usize) {
        let [one, other] = &mut self.values;
        let all = ..shape.place(band).start;
        for (one, other) in one[all].iter_mut().zip(&other[all]) {
            *one = f32::midpoint(*one, *other);
        }
    }
}

/// Keeps the shape of a band for others to copy from. It is as loud there as if each value had an energy of 1.
fn keep(out: &mut [f32], values: &[f32]) {
    out.copy_from_slice(values);
    scale(out, libm::sqrtf(float(count(values))));
}

/// How many there are.
fn count(values: &[f32]) -> i32 {
    i32::try_from(values.len()).unwrap_or(i32::MAX)
}

impl Reader<'_, '_> {
    /// Reads a band of both channels, unless each has a shape of its own. `out` gets what others can copy from. Tells in
    /// which blocks there is anything.
    fn pair(&mut self, one: &mut [f32], other: &mut [f32], whole: Part, out: &mut [f32]) -> u32 {
        if one.len() == 1 {
            one[0] = self.sign();
            other[0] = self.sign();
            keep(out, one);
            return 1;
        }
        let used = self.range.used_eighths();
        let share = self.stereo_share(one.len(), &whole);
        // Without a share there may be a flag for the second channel being the first one upside down.
        let has_flag = share.is_none() && whole.bits > 2 * BIT && self.left > 2 * BIT;
        let is_turned = has_flag && self.range.bit(2);
        let share = share.unwrap_or(Share::FIRST);
        let cost = self.range.used_eighths() - used;
        self.left -= cost;
        let bits = whole.bits - cost;

        let [gain, other_gain] = share.gains();
        let hits;
        if one.len() == 2 {
            // The two shapes are at a right angle, so that a sign is all it takes to know the second.
            let has_sign = share != Share::FIRST && share != Share::SECOND;
            let mut sign = 1.0;
            let mut bits = bits;
            if has_sign {
                bits -= BIT;
                self.left -= BIT;
                if self.range.raw(1) == 1 {
                    sign = -1.0;
                }
            }
            let is_swapped = share.0 > Share::ALL / 2;
            let (long, short) = if is_swapped {
                (&mut *other, &mut *one)
            } else {
                (&mut *one, &mut *other)
            };
            hits = self.single(long, Part { bits, ..whole });
            keep(out, long);
            short.copy_from_slice(&[-sign * long[1], sign * long[0]]);
            for (one, other) in one.iter_mut().zip(&mut *other) {
                let (middle, side) = (gain * *one, other_gain * *other);
                (*one, *other) = (middle - side, middle + side);
            }
        } else {
            let (fill, _) = share.fills(&whole);
            let middle = Part { fill, ..whole };
            let side = Part {
                gain: other_gain,
                source: None,
                fill: 0,
                ..whole
            };
            let [first, second] = Share::split(bits, share.lean(one.len()));
            let parts = [
                Part {
                    bits: first,
                    ..middle
                },
                Part {
                    bits: second,
                    ..side
                },
            ];
            let [first, second] = self.both([&mut *one, &mut *other], parts, share, Self::single);
            hits = first.bitor(second);
            keep(out, one);
            unmix(one, other, gain);
        }
        if is_turned {
            scale(other, -1.0);
        }
        hits
    }

    /// Reads a band that has one shape. Tells in which blocks there is anything.
    fn single(&mut self, values: &mut [f32], whole: Part) -> u32 {
        if values.len() == 1 {
            values[0] = self.sign();
            return 1;
        }
        let mut part = whole;
        let mut kept = [0.0; MOST_VALUES];
        let kept = &mut kept[..values.len()];
        if let Some(source) = part.source {
            kept.copy_from_slice(source);
        }

        // What can be copied has to be split in the same way as what is read.
        let joins = self.split.max(0).cast_unsigned();
        for join in 0..joins {
            turn(kept, 1_usize.shl(join));
            part.fill = joined(part.fill);
        }
        part.blocks.shr_assign(joins);
        let mut width = values.len() / part.blocks;
        let mut splits = 0;
        while width.is_multiple_of(2) && splits < -self.split {
            turn(kept, part.blocks);
            part.fill.bitor_assign(part.fill.shl(part.blocks));
            part.blocks *= 2;
            width /= 2;
            splits += 1;
        }
        let blocks = part.blocks;
        let order = Order::new(blocks.shl(joins), whole.blocks == 1);
        if blocks > 1 {
            order.gather(kept);
        }
        if part.source.is_some() {
            part.source = Some(kept);
        }

        let mut hits = self.part(values, part);
        if blocks > 1 {
            order.scatter(values);
        }
        for split in 1..=splits {
            let blocks = blocks.shr(split);
            hits.bitor_assign(hits.shr(blocks));
            turn(values, blocks);
        }
        for join in 0..joins {
            hits = parted(hits);
            turn(values, 1_usize.shl(join));
        }
        hits.bitand(1_u32.shl(blocks.shr(splits).shl(joins)) - 1)
    }

    /// Reads a part of a band, which may be all of it.
    fn part(&mut self, values: &mut [f32], part: Part) -> u32 {
        let costs = Costs::new(self.band, part.doubled);
        // With more bits than a number of pulses can make use of, each half gets its own.
        if part.doubled >= 0 && part.bits > costs.of_most() + 11 && values.len() > 2 {
            self.halves(values, part)
        } else {
            self.whole(values, part, costs)
        }
    }

    /// Reads both halves of a part, each with its own share of the energy.
    fn halves(&mut self, values: &mut [f32], whole: Part) -> u32 {
        let (one, other) = values.split_at_mut(values.len() / 2);
        let width = one.len();
        let mut half = Part {
            doubled: whole.doubled - 1,
            blocks: whole.blocks.div_ceil(2),
            ..whole
        };
        if whole.blocks == 1 {
            half.fill = whole.fill.bitand(1).bitor(whole.fill.shl(1_u32));
        }
        let used = self.range.used_eighths();
        let share = self.share_of_halves(width, &half, whole.blocks > 1);
        let share = share.unwrap_or(Share::FIRST);
        let cost = self.range.used_eighths() - used;
        self.left -= cost;

        let mut lean = share.lean(width);
        if whole.blocks > 1 && share.0 % Share::ALL != 0 {
            // A quiet block gets more than it seems to need, as it is easily heard next to a loud one.
            if share.0 > Share::ALL / 2 {
                lean -= lean.shr(4 - half.doubled);
            } else {
                lean = (lean + (count(one) * BIT).shr(5 - half.doubled)).min(0);
            }
        }
        let [bits, other_bits] = Share::split(whole.bits - cost, lean);
        let [gain, other_gain] = share.gains();
        let (fill, other_fill) = share.fills(&half);
        let (source, other_source) = whole.source.map(|source| source.split_at(width)).unzip();
        let parts = [
            Part {
                bits,
                gain: whole.gain * gain,
                source,
                fill,
                ..half
            },
            Part {
                bits: other_bits,
                gain: whole.gain * other_gain,
                source: other_source,
                fill: other_fill,
                ..half
            },
        ];
        let [first, second] = self.both([one, other], parts, share, Self::part);
        first.bitor(second.shl(whole.blocks / 2))
    }

    /// Reads two parts, the one with more bits first. What it has no use for goes to the other, if that has any energy.
    fn both(
        &mut self,
        [one, other]: [&mut [f32]; 2],
        [mut first, mut second]: [Part; 2],
        share: Share,
        read: fn(&mut Self, &mut [f32], Part) -> u32,
    ) -> [u32; 2] {
        let left = self.left;
        if first.bits >= second.bits {
            let hits = read(self, one, first);
            if share != Share::FIRST {
                second.bits += (first.bits - (left - self.left) - 3 * BIT).max(0);
            }
            [hits, read(self, other, second)]
        } else {
            let hits = read(self, other, second);
            if share != Share::SECOND {
                first.bits += (second.bits - (left - self.left) - 3 * BIT).max(0);
            }
            [read(self, one, first), hits]
        }
    }

    /// Reads a part that has one number of pulses.
    fn whole(&mut self, values: &mut [f32], part: Part, costs: Costs) -> u32 {
        let mut choice = costs.nearest(part.bits);
        while choice > 0 && costs.of(choice) > self.left {
            choice -= 1;
        }
        self.left -= costs.of(choice);
        if choice > 0 {
            let pulses = pulses::pulses(choice);
            return pulses::read(
                self.range,
                values,
                pulses,
                part.blocks,
                self.spread,
                part.gain,
            );
        }

        let fill = part.fill.bitand(1_u32.shl(part.blocks) - 1);
        if fill == 0 {
            values.fill(0.0);
            return 0;
        }
        let hits = if let Some(source) = part.source {
            for (value, source) in values.iter_mut().zip(source) {
                *value = source + self.random.sign(1.0 / 256.0);
            }
            fill
        } else {
            self.random.fill(values);
            1_u32.shl(part.blocks) - 1
        };
        normalise(values, part.gain);
        hits
    }

    /// The only value of a band.
    fn sign(&mut self) -> f32 {
        if self.left < BIT {
            return 1.0;
        }
        self.left -= BIT;
        if self.range.raw(1) == 1 { -1.0 } else { 1.0 }
    }

    /// How two channels share the energy of a band with this many values.
    fn stereo_share(&mut self, width: usize, whole: &Part) -> Option<Share> {
        if self.is_shared {
            return None;
        }
        let (offset, odds, freedoms) = if width == 2 {
            (16, Odds::Same, 2)
        } else {
            (4, Odds::First, 2 * width - 1)
        };
        self.share(whole, offset, freedoms, odds)
    }

    /// How two halves with this many values share the energy of a part.
    fn share_of_halves(&mut self, width: usize, half: &Part, has_blocks: bool) -> Option<Share> {
        let odds = if has_blocks { Odds::Same } else { Odds::Even };
        self.share(half, 4, 2 * width - 1, odds)
    }

    /// Reads a share if there are bits for it, as precisely as is of use for this many `freedoms`, which are the
    /// numbers that the shapes are made of but for the share. `part` is one of those that share.
    fn share(&mut self, part: &Part, offset: i32, freedoms: usize, odds: Odds) -> Option<Share> {
        /// 2 to the power of 14, and of each eighth more.
        const POWERS: [i32; 8] = [16384, 17866, 19483, 21247, 23170, 25267, 27554, 30048];

        let pulse = i32::from(LOG_WIDTHS[self.band]) + part.doubled * BIT;
        let freedoms = i32::try_from(freedoms).unwrap_or(i32::MAX);
        let fair = (part.bits + freedoms * (pulse / 2 - offset)) / freedoms;
        let bits = fair.min(part.bits - pulse - 4 * BIT).min(8 * BIT);
        if bits < BIT / 2 {
            return None;
        }
        let power = POWERS[bits.bitand(7).cast_unsigned() as usize].shr(14 - bits / BIT);
        let steps = (power + 1) / 2 * 2;
        let step = self.step(steps.cast_unsigned(), odds).cast_signed();
        Some(Share(step * Share::ALL / steps))
    }

    /// One of the numbers from 0 to `steps`.
    fn step(&mut self, steps: u32, odds: Odds) -> u32 {
        let half = steps / 2;
        match odds {
            Odds::Same => self.range.number(steps + 1),
            Odds::First => {
                // The lower half has three parts each, and the upper one has one.
                let low = 3 * (half + 1);
                let all = low + half;
                let at = self.range.position(all);
                if at < low {
                    let step = at / 3;
                    self.range.take(3 * step, 3 * step + 3, all);
                    step
                } else {
                    self.range.take(at, at + 1, all);
                    half + 1 + at - low
                }
            }
            Odds::Even => {
                // One part for the first, and one more for each until the middle.
                let all = (half + 1).pow(2);
                let at = self.range.position(all);
                let (step, start, size);
                if at < half * (half + 1) / 2 {
                    step = ((8 * at + 1).isqrt() - 1) / 2;
                    size = step + 1;
                    start = step * size / 2;
                } else {
                    step = (2 * (steps + 1) - (8 * (all - at - 1) + 1).isqrt()) / 2;
                    size = steps + 1 - step;
                    start = all - size * (size + 1) / 2;
                }
                self.range.take(start, start + size, all);
                step
            }
        }
    }
}

impl Share {
    /// All for the first.
    const FIRST: Self = Self(0);

    /// All for the second.
    const SECOND: Self = Self(Self::ALL);

    const ALL: i32 = 16384;

    /// What to multiply the first and the second with.
    fn gains(self) -> [f32; 2] {
        self.amplitudes().map(|part| float(part) / 32768.0)
    }

    /// The same in whole numbers, as bits depend on it, so that all decoders need to have the same.
    fn amplitudes(self) -> [i32; 2] {
        match self.0 {
            0 => [32767, 0],
            Self::ALL => [0, 32767],
            share => [share, Self::ALL - share].map(cosine),
        }
    }

    /// How many more eighths of a bit the second gets than the first, for parts of this many values.
    fn lean(self, width: usize) -> i32 {
        let width = i32::try_from(width).unwrap_or(i32::MAX);
        match self.0 {
            0 => -Self::ALL,
            Self::ALL => Self::ALL,
            _ => {
                let [first, second] = self.amplitudes();
                product((width - 1) * 128, logarithm(second) - logarithm(first))
            }
        }
    }

    /// Shares out the bits.
    fn split(bits: i32, lean: i32) -> [i32; 2] {
        let first = ((bits - lean) / 2).min(bits).max(0);
        [first, bits - first]
    }

    /// Which blocks of its source each of them can use.
    fn fills(self, part: &Part) -> (u32, u32) {
        let blocks = 1_u32.shl(part.blocks) - 1;
        let fill = match self.0 {
            0 => part.fill.bitand(blocks),
            Self::ALL => part.fill.bitand(blocks.shl(part.blocks)),
            _ => part.fill,
        };
        (fill, fill.shr(part.blocks))
    }
}

/// The product of two numbers, of which one is in parts of 32,768.
fn product(one: i32, other: i32) -> i32 {
    (one * other + 16384).shr(15)
}

/// The cosine of an angle, of which 16,384 are a right one, in parts of 32,768.
fn cosine(angle: i32) -> i32 {
    let square = (angle.pow(2) + 4096).shr(13);
    let series = product(square, 8277 + product(-626, square));
    1 + (32767 - square) + product(square, -7651 + series)
}

/// The base-2 logarithm in parts of 2,048, less that of some other number.
fn logarithm(number: i32) -> i32 {
    let length = (32 - number.leading_zeros()).cast_signed();
    let top = number.shl(15 - length);
    length * 2048 + product(top, 7932 + product(top, -2597))
}

/// Makes left and right from what they have in common, which is to have an amplitude of `gain`, and what they differ by.
fn unmix(one: &mut [f32], other: &mut [f32], gain: f32) {
    let (mut both, mut side) = (0.0, 0.0);
    for (one, other) in one.iter().zip(&*other) {
        both += one * other;
        side += other * other;
    }
    let energy = gain * gain + side;
    let energies = [energy - 2.0 * gain * both, energy + 2.0 * gain * both];
    if energies.iter().any(|&energy| energy < 6e-4) {
        other.copy_from_slice(one);
        return;
    }
    let [left, right] = energies.map(|energy| 1.0 / libm::sqrtf(energy));
    for (one, other) in one.iter_mut().zip(other) {
        let (middle, side) = (gain * *one, *other);
        *one = left * (middle - side);
        *other = right * (middle + side);
    }
}

/// Turns pairs of values that are `far` apart into what they have in common and what they differ by, or back. This makes
/// one long block from two short ones, or the other way round (section 4.3.4.5).
fn turn(values: &mut [f32], far: usize) {
    for pairs in values.chunks_exact_mut(2 * far) {
        let (one, other) = pairs.split_at_mut(far);
        for (one, other) in one.iter_mut().zip(other) {
            let parts = [*one, *other].map(|value| FRAC_1_SQRT_2 * value);
            (*one, *other) = (parts[0] + parts[1], parts[0] - parts[1]);
        }
    }
}

/// Which blocks have anything after each two became one.
fn joined(hits: u32) -> u32 {
    let is_hit = |&block: &u32| hits.shr(2 * block).bitand(0b11) != 0;
    (0..4)
        .filter(is_hit)
        .fold(0, |all, block| all.bitor(1_u32.shl(block)))
}

/// Which blocks have anything after each became two.
fn parted(hits: u32) -> u32 {
    let is_hit = |&block: &u32| hits.shr(block).bitand(1) != 0;
    (0..4)
        .filter(is_hit)
        .fold(0, |all, block| all.bitor(0b11_u32.shl(2 * block)))
}

/// How the values of blocks are put one block after the other. In a band the first values of all blocks come first, then
/// the second ones.
struct Order {
    /// How many there are.
    blocks: usize,

    /// Where the blocks go if they come from [`turn`], which leaves them in some other order than that of time.
    places: Option<&'static [usize; 8]>,
}

impl Order {
    /// For up to 8 blocks if they come from [`turn`], and else for up to 16.
    fn new(blocks: usize, is_turned: bool) -> Self {
        const PLACES: [[usize; 8]; 4] = [
            [0; 8],
            [1, 0, 0, 0, 0, 0, 0, 0],
            [3, 0, 2, 1, 0, 0, 0, 0],
            [7, 0, 4, 3, 6, 1, 5, 2],
        ];
        Self {
            blocks,
            places: is_turned.then(|| &PLACES[blocks.trailing_zeros() as usize]),
        }
    }

    /// Where a block goes.
    fn place(&self, block: usize) -> usize {
        self.places.map_or(block, |places| places[block])
    }

    /// Puts the values of each block together.
    fn gather(&self, values: &mut [f32]) {
        let mut from = [0.0; MOST_VALUES];
        let from = &mut from[..values.len()];
        from.copy_from_slice(values);
        let width = values.len() / self.blocks;
        for block in 0..self.blocks {
            let to = &mut values[self.place(block) * width..][..width];
            let from = from.iter().skip(block).step_by(self.blocks);
            to.iter_mut().zip(from).for_each(|(to, from)| *to = *from);
        }
    }

    /// Undoes [`Order::gather`].
    fn scatter(&self, values: &mut [f32]) {
        let mut from = [0.0; MOST_VALUES];
        let from = &mut from[..values.len()];
        from.copy_from_slice(values);
        let width = values.len() / self.blocks;
        for block in 0..self.blocks {
            let from = &from[self.place(block) * width..][..width];
            let to = values.iter_mut().skip(block).step_by(self.blocks);
            to.zip(from).for_each(|(to, from)| *to = *from);
        }
    }
}
