//! What is stored for a frame, except for its pulses (RFC 6716 sections 4.2.7.3 to 4.2.7.7).

use core::array;
use core::ops::{BitAnd, Shl, Shr};

use super::fixed::{random, scale};
use super::lsf::Lsf;
use super::pulses::Pulses;
use super::tables::{
    ANY_OF_4, ANY_OF_6, ANY_OF_8, BLENDS, CONTOUR, CONTOURS, GAIN_STEPS, GAINS, KINDS_ACTIVE,
    KINDS_INACTIVE, LAG_STEPS, LAGS, NARROW_CONTOUR, NARROW_CONTOURS, NARROW_SHORT_CONTOUR,
    NARROW_SHORT_CONTOURS, PERIODICITY, PITCH_FILTER_0, PITCH_FILTER_1, PITCH_FILTER_2,
    PITCH_FILTERS_0, PITCH_FILTERS_1, PITCH_FILTERS_2, PITCH_SCALE, PITCH_SCALES, SHORT_CONTOUR,
    SHORT_CONTOURS,
};
use super::{MOST_SAMPLES, Rate, Shape};
use crate::range::RangeDecoder;

/// How many parts of 5 ms the longest frame has. The others have half of that.
pub(super) const MOST_PARTS: usize = 4;

/// The frame of one channel. It lasts 10 or 20 ms.
#[derive(Clone, Debug)]
pub(super) struct Frame {
    /// How many parts it has.
    pub(super) parts: usize,

    /// What it sounds like.
    pub(super) kind: Kind,

    /// How loud it is.
    pub(super) gains: Gains,

    /// The filter for its second half, or for all of it.
    pub(super) lsf: Lsf,

    /// The filter for the first half is this many quarters of the way from the last frame's to this one's.
    pub(super) blend: u8,

    /// What repeats, if it is voiced.
    pub(super) pitch: Option<Pitch>,

    /// Where to start with the random signs.
    pub(super) seed: u8,
}

/// What a frame sounds like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Kind(u8);

/// The loudness of each part.
#[derive(Clone, Copy, Debug)]
pub(super) struct Gains {
    /// Whether the first does not depend on the last one of another frame.
    pub(super) is_first_whole: bool,

    /// The first may be whole, all others tell how far they are from the last one.
    pub(super) steps: [u8; MOST_PARTS],
}

/// How a voiced frame repeats what was heard before.
#[derive(Clone, Copy, Debug)]
pub(super) struct Pitch {
    /// How many samples before each part.
    pub(super) lags: [usize; MOST_PARTS],

    /// How much of the five samples around that place each part repeats, Q7. The latest comes first.
    pub(super) filters: [[i8; 5]; MOST_PARTS],

    /// How much of the sound before the frame there is to repeat, Q14.
    pub(super) scale: i16,
}

/// How much of the frame before it in the same packet a frame depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Link {
    /// There is none.
    First,

    /// There are some, but this channel is not in the last one.
    Gap,

    /// It has the gain and the pitch relative to those of the last one.
    Next,
}

impl Kind {
    /// One without anything to hear.
    pub(super) const NONE: Self = Self(0);

    fn read(range: &mut RangeDecoder, is_active: bool) -> Self {
        Self(if is_active {
            2 + range.symbol(&KINDS_ACTIVE, 8)
        } else {
            range.symbol(&KINDS_INACTIVE, 8)
        })
    }

    /// Whether it has a pitch.
    pub(super) fn is_voiced(self) -> bool {
        self.signal() == 2
    }

    /// 0 for a frame that is likely noise, 1 for other unvoiced sound, and 2 for voiced sound.
    pub(super) fn signal(self) -> usize {
        usize::from(self.0 / 2)
    }

    /// Which of the two offsets it has.
    pub(super) fn has_high_offset(self) -> bool {
        self.0 % 2 == 1
    }

    /// How much farther from 0 a pulse is than its number tells, Q10. This is added even to those that are 0.
    pub(super) fn offset(self) -> i32 {
        match (self.is_voiced(), self.has_high_offset()) {
            (true, false) => 32,
            (false, false) | (true, true) => 100,
            (false, true) => 240,
        }
    }
}

impl Frame {
    /// Reads a frame. `last_lag` is that of the last frame in the packet, if it was voiced, and
    /// becomes that of this one.
    pub(super) fn read(
        range: &mut RangeDecoder,
        shape: &Shape,
        is_active: bool,
        link: Link,
        last_lag: &mut Option<i16>,
    ) -> Self {
        let Shape { rate, parts, .. } = *shape;
        let kind = Kind::read(range, is_active);
        let gains = Gains::read(range, kind, parts, link);
        let lsf = Lsf::read(range, rate.codebook(), kind.is_voiced());
        let blend = if parts == MOST_PARTS {
            range.symbol(&BLENDS, 8)
        } else {
            4
        };
        let before = last_lag.take().filter(|_| link == Link::Next);
        let pitch = if kind.is_voiced() {
            let lag = last_lag.insert(Pitch::read_lag(range, rate, before));
            Some(Pitch::read(range, rate, parts, link, *lag))
        } else {
            None
        };
        Self {
            parts,
            kind,
            gains,
            lsf,
            blend,
            pitch,
            seed: range.symbol(&ANY_OF_4, 8),
        }
    }

    /// What goes into the filters, Q14: the pulses with some noise, for which half of them change their sign.
    pub(super) fn excitation(&self, pulses: &Pulses) -> [i32; MOST_SAMPLES] {
        let mut seed = i32::from(self.seed);
        pulses.map(|pulse| {
            let pulse = i32::from(pulse);
            seed = random(seed);
            // Pulses are a little nearer to 0 than they say, as small ones are more likely.
            let value = pulse * (1 << 14) + (self.kind.offset() - 80 * pulse.signum()) * 16;
            let value = if seed < 0 { -value } else { value };
            seed = seed.wrapping_add(pulse);
            value
        })
    }
}

impl Gains {
    fn read(range: &mut RangeDecoder, kind: Kind, parts: usize, link: Link) -> Self {
        let is_first_whole = link != Link::Next;
        let mut steps = [0; MOST_PARTS];
        for (index, step) in steps[..parts].iter_mut().enumerate() {
            *step = if index == 0 && is_first_whole {
                8 * range.symbol(&GAINS[kind.signal()], 8) + range.symbol(&ANY_OF_8, 8)
            } else {
                range.symbol(&GAIN_STEPS, 8)
            };
        }
        Self {
            is_first_whole,
            steps,
        }
    }

    /// What to multiply each part with, Q16. `last` is the step of the part before.
    pub(super) fn values(self, parts: usize, last: &mut i32) -> [i32; MOST_PARTS] {
        let mut values = [0; MOST_PARTS];
        for (index, (value, step)) in values.iter_mut().zip(self.steps).take(parts).enumerate() {
            let step = i32::from(step);
            let next = if index == 0 && self.is_first_whole {
                step.max(*last - 16)
            } else {
                // Far up, the steps are twice as large.
                let step = step - 4;
                let far = *last + 8;
                *last + step + (step - far).max(0)
            };
            *last = next.clamp(0, 63);
            *value = Self::power((scale(1_907_825, *last) + 2090).min(3967));
        }
        values
    }

    /// About 2 to the power of this many 128ths.
    fn power(exponent: i32) -> i32 {
        let whole = 1_i32.shl(exponent.shr(7_u32));
        let part = exponent.bitand(0x7F);
        let part = part + scale(part * (128 - part), -174);
        if exponent < 2048 {
            whole + (whole * part).shr(7_u32)
        } else {
            whole + whole.shr(7_u32) * part
        }
    }
}

impl Pitch {
    /// Repeats a quarter of what the frame itself had this many samples before, and nothing from before the frame.
    pub(super) const fn faint(lag: usize) -> Self {
        Self {
            lags: [lag; MOST_PARTS],
            filters: [[0, 0, 32, 0, 0]; MOST_PARTS],
            scale: 0,
        }
    }

    /// Reads all that comes after the `lag` of the frame.
    fn read(range: &mut RangeDecoder, rate: Rate, parts: usize, link: Link, lag: i16) -> Self {
        let contour = Self::read_contour(range, rate, parts);
        let khz = i16::from(rate.khz());
        let lags = contour.map(|step| {
            // From 2 to 18 ms.
            let lag = 2 * khz + lag + i16::from(step);
            usize::from(lag.clamp(2 * khz, 18 * khz).unsigned_abs())
        });

        let (likelihoods, all): (&[u8], &[[i8; 5]]) = match range.symbol(&PERIODICITY, 8) {
            0 => (&PITCH_FILTER_0, &PITCH_FILTERS_0),
            1 => (&PITCH_FILTER_1, &PITCH_FILTERS_1),
            _ => (&PITCH_FILTER_2, &PITCH_FILTERS_2),
        };
        let mut filters = [[0; 5]; MOST_PARTS];
        for filter in &mut filters[..parts] {
            *filter = all[usize::from(range.symbol(likelihoods, 8))];
        }
        let scale = if link == Link::First {
            range.symbol(&PITCH_SCALE, 8)
        } else {
            0
        };
        Self {
            lags,
            filters,
            scale: PITCH_SCALES[usize::from(scale)],
        }
    }

    /// How many samples more than 2 ms the lag is. This can be too many, or less than 0.
    fn read_lag(range: &mut RangeDecoder, rate: Rate, last: Option<i16>) -> i16 {
        if let Some(last) = last {
            let step = range.symbol(&LAG_STEPS, 8);
            if step > 0 {
                return last + i16::from(step) - 9;
            }
        }
        let low: &[u8] = match rate {
            Rate::Narrow => &ANY_OF_4,
            Rate::Medium => &ANY_OF_6,
            Rate::Wide => &ANY_OF_8,
        };
        let start = i16::from(range.symbol(&LAGS, 8)) * i16::from(rate.khz() / 2);
        start + i16::from(range.symbol(low, 8))
    }

    /// How much longer the lag of each part is than that of the frame.
    fn read_contour(range: &mut RangeDecoder, rate: Rate, parts: usize) -> [i8; MOST_PARTS] {
        if parts == MOST_PARTS {
            let (likelihoods, contours): (&[u8], &[_]) = match rate {
                Rate::Narrow => (&NARROW_CONTOUR, &NARROW_CONTOURS),
                Rate::Medium | Rate::Wide => (&CONTOUR, &CONTOURS),
            };
            contours[usize::from(range.symbol(likelihoods, 8))]
        } else {
            let (likelihoods, contours): (&[u8], &[[i8; 2]]) = match rate {
                Rate::Narrow => (&NARROW_SHORT_CONTOUR, &NARROW_SHORT_CONTOURS),
                Rate::Medium | Rate::Wide => (&SHORT_CONTOUR, &SHORT_CONTOURS),
            };
            let contour = contours[usize::from(range.symbol(likelihoods, 8))];
            array::from_fn(|part| contour.get(part).copied().unwrap_or(0))
        }
    }
}
