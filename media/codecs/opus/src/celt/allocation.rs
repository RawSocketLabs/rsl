//! How the bits of a frame are shared out among its bands (RFC 6716 section 4.3.3).

use core::ops::Range;
use core::{array, mem};

use super::Shape;
use super::energy::Precision;
use super::tables::{ALLOCATIONS, BANDS, CAPS, EDGES, LOG_WIDTHS, LOGS};
use crate::range::RangeDecoder;

/// What each band gets. All numbers of bits here are in eighths of one.
#[derive(Clone, Debug, Default)]
pub(super) struct Allocation {
    /// For the shape of each band.
    pub(super) shapes: [i32; BANDS],

    /// For its level.
    pub(super) precision: [Precision; BANDS],

    /// Bands from this one on get nothing for their shape.
    pub(super) coded: usize,

    /// Bands from this one on have a single shape for both channels.
    pub(super) shared: usize,

    /// Whether the channels of the other bands are stored as they are, and not as what they have in common and what
    /// they differ by.
    pub(super) is_dual: bool,

    /// What no band had a use for so far.
    pub(super) balance: i32,
}

/// What an encoder can set to have other bands get more.
#[derive(Clone, Debug)]
pub(super) struct Wishes {
    /// The most that each band can use.
    caps: [i32; BANDS],

    /// How much more each band gets.
    boosts: [i32; BANDS],

    /// Below 5 low bands get more, and above high ones do.
    trim: i32,
}

/// What a frame with little space keeps for flags.
struct Reserved {
    /// To end the bands that get nothing.
    skip: i32,

    /// For [`Allocation::shared`].
    shared: i32,

    /// For [`Allocation::is_dual`].
    dual: i32,
}

/// What bands get at different rates.
struct Rates<'a> {
    shape: &'a Shape,
    wishes: &'a Wishes,

    /// With less than this, a band has nothing for its shape.
    least: [i32; BANDS],

    /// How much more each band gets by [`Wishes::trim`].
    tilts: [i32; BANDS],
}

/// A whole bit.
pub(super) const BIT: i32 = 8;

/// How much fewer bits the level of a band gets for each of its values than its shape, half the logarithm of their number
/// aside.
const FINE_OFFSET: i32 = 21;

/// How many steps there are from one row of [`ALLOCATIONS`] to the next.
const STEPS: i32 = 64;

impl Wishes {
    /// Reads them.
    pub(super) fn read(range: &mut RangeDecoder, shape: &Shape) -> Self {
        let caps = &CAPS[usize::from(shape.size)][usize::from(shape.channels - 1)];
        let mut wishes = Self {
            caps: array::from_fn(|band| (i32::from(caps[band]) + 64) * shape.values(band) / 4),
            boosts: [0; BANDS],
            trim: 5,
        };
        let mut total = range.len() * BIT;
        let mut first_rarity = 6;
        for band in shape.bands.clone() {
            let values = shape.values(band);
            let step = (values * BIT).min(values.max(6 * BIT));
            let boost = &mut wishes.boosts[band];
            let mut rarity = first_rarity;
            while range.used_eighths() + rarity * BIT < total && *boost < wishes.caps[band] {
                if !range.bit(rarity.cast_unsigned()) {
                    break;
                }
                *boost += step;
                total -= step;
                rarity = 1;
            }
            if *boost > 0 {
                first_rarity = (first_rarity - 1).max(2);
            }
        }
        if range.used_eighths() + 6 * BIT <= total {
            let odds = [126, 124, 119, 109, 87, 41, 19, 9, 4, 2, 0];
            wishes.trim = range.symbol(&odds, 7).into();
        }
        wishes
    }
}

impl Reserved {
    /// Takes it from what there is.
    fn of(total: &mut i32, shape: &Shape) -> Self {
        let mut take = |bits| {
            let taken = if *total >= bits { bits } else { 0 };
            *total -= taken;
            taken
        };
        let skip = take(BIT);
        let (mut shared, mut dual) = (0, 0);
        if shape.channels == 2 {
            shared = take(LOGS[shape.bands.len()].into());
            if shared > 0 {
                dual = take(BIT);
            }
        }
        Self { skip, shared, dual }
    }
}

impl Rates<'_> {
    /// What each band gets at the highest rate that `total` is enough for.
    fn best(&self, total: i32) -> [i32; BANDS] {
        let fits = |bits: &[i32; BANDS]| self.shares(bits).iter().sum::<i32>() <= total;
        let (mut low, mut high) = (1, ALLOCATIONS.len() - 1);
        while low <= high {
            let middle = usize::midpoint(low, high);
            if fits(&self.row(middle)) {
                low = middle + 1;
            } else {
                high = middle - 1;
            }
        }
        let (below, above) = (self.row(low - 1), self.row(low));
        let between = |step: i32| -> [i32; BANDS] {
            array::from_fn(|band| {
                let more = (above[band] - below[band]).max(0);
                below[band] + step * more / STEPS
            })
        };
        let (mut low, mut high) = (0, STEPS);
        while high - low > 1 {
            let middle = i32::midpoint(low, high);
            if fits(&between(middle)) {
                low = middle;
            } else {
                high = middle;
            }
        }
        self.shares(&between(low))
    }

    /// What each band is to get by a row of [`ALLOCATIONS`]. The one after the last has the most that they can use.
    fn row(&self, row: usize) -> [i32; BANDS] {
        let Self { shape, wishes, .. } = self;
        let mut bits = [0; BANDS];
        for band in shape.bands.clone() {
            let usual = ALLOCATIONS.get(row).map(|row| i32::from(row[band]));
            let usual = usual.map(|usual| shape.values(band) * usual / 4);
            let mut get = usual.unwrap_or(wishes.caps[band]);
            if get > 0 {
                get = (get + self.tilts[band]).max(0);
            }
            if row > 0 {
                get += wishes.boosts[band];
            }
            bits[band] = get;
        }
        bits
    }

    /// Cuts what bands are to get down to what makes sense. Those above the last that has enough for a shape only get
    /// something for their level.
    fn shares(&self, bits: &[i32; BANDS]) -> [i32; BANDS] {
        let floor = self.shape.floor();
        let mut shares = [0; BANDS];
        let mut has_shape = false;
        for band in self.shape.bands.clone().rev() {
            has_shape |= bits[band] >= self.least[band];
            shares[band] = if has_shape {
                bits[band].min(self.wishes.caps[band])
            } else if bits[band] >= floor {
                floor
            } else {
                0
            };
        }
        shares
    }
}

impl<'a> Rates<'a> {
    fn new(shape: &'a Shape, wishes: &'a Wishes) -> Self {
        let tilt = |band: usize| {
            let above = shape.bands.end.saturating_sub(band + 1);
            let above = i32::try_from(above).unwrap_or(0);
            let by = wishes.trim - 5 - i32::from(shape.size);
            let tilt = (shape.values(band) * by * above * BIT).div_euclid(64);
            // A single value has more use for its level.
            let single = if shape.width(band) == 1 {
                shape.floor()
            } else {
                0
            };
            tilt - single
        };
        Self {
            shape,
            wishes,
            least: array::from_fn(|band| (shape.width(band) * 3 / 2).max(shape.floor())),
            tilts: array::from_fn(tilt),
        }
    }
}

impl Shape {
    /// What it takes to have one more bit for the level of a band.
    fn floor(&self) -> i32 {
        i32::from(self.channels) * BIT
    }
}

impl Allocation {
    /// Works it out from what is left of the frame, and from a few flags.
    pub(super) fn read(
        range: &mut RangeDecoder,
        shape: &Shape,
        wishes: &Wishes,
        total: i32,
    ) -> Self {
        let mut total = total.max(0);
        let mut reserved = Reserved::of(&mut total, shape);
        let rates = Rates::new(shape, wishes);
        let mut allocation = Self {
            shapes: rates.best(total),
            coded: shape.bands.end,
            ..Self::default()
        };
        let first = shape.bands.start;
        let mut left = total - allocation.shapes.iter().sum::<i32>();
        allocation.skip(range, &rates, &mut reserved, &mut left);

        if reserved.shared > 0 {
            let count = u32::try_from(allocation.coded - first + 1).unwrap_or(u32::MAX);
            allocation.shared = first + range.number(count) as usize;
        }
        if allocation.shared <= first {
            left += reserved.dual;
        } else if reserved.dual > 0 {
            allocation.is_dual = range.bit(1);
        }

        // The rest is for all values alike, and what is left of that for the first ones.
        let coded = first..allocation.coded;
        let each = left / between(&coded);
        left -= each * between(&coded);
        for band in coded.clone() {
            allocation.shapes[band] += each * between(&(band..band + 1));
        }
        for band in coded {
            let more = left.min(between(&(band..band + 1)));
            allocation.shapes[band] += more;
            left -= more;
        }
        allocation.split(shape, wishes);
        allocation
    }

    /// Takes away what the highest bands have for their shapes, until a flag says to stop. `left` is what no band has
    /// yet.
    fn skip(
        &mut self,
        range: &mut RangeDecoder,
        rates: &Rates,
        reserved: &mut Reserved,
        left: &mut i32,
    ) {
        let Rates {
            shape,
            wishes,
            least,
            ..
        } = rates;
        let first = shape.bands.start;
        let floor = shape.floor();
        // An encoder would not ask for a band to have more and then leave it out.
        let is_boosted = |&band: &usize| wishes.boosts[band] > 0;
        let kept = shape.bands.clone().rfind(is_boosted).unwrap_or(first);
        while self.coded - 1 > kept {
            let band = self.coded - 1;
            // What it would have with its part of what is left.
            let coded = between(&(first..self.coded));
            let each = *left / coded;
            let rest = (*left - each * coded - between(&(first..band))).max(0);
            let mut bits = self.shapes[band] + each * between(&(band..self.coded)) + rest;
            if bits >= least[band].max(floor + BIT) {
                if range.bit(1) {
                    return;
                }
                *left -= BIT;
                bits -= BIT;
            }
            *left += self.shapes[band] + reserved.shared;
            if reserved.shared > 0 {
                reserved.shared = LOGS[band - first].into();
            }
            self.shapes[band] = if bits >= floor { floor } else { 0 };
            *left -= self.shapes[band] + reserved.shared;
            self.coded = band;
        }
        *left += reserved.skip;
    }

    /// Splits what each band has into what is for its shape and what is for its level.
    fn split(&mut self, shape: &Shape, wishes: &Wishes) {
        let channels = i32::from(shape.channels);
        for band in shape.bands.start..self.coded {
            let bits = &mut self.shapes[band];
            *bits += self.balance;
            let width = shape.width(band);
            let mut precision = Precision {
                bits: 0,
                is_last: true,
            };
            let mut unused;
            if width > 1 {
                unused = (*bits - wishes.caps[band]).max(0);
                *bits -= unused;
                // An angle between the channels is one more thing to store.
                let has_angle = channels == 2 && width > 2 && !self.is_dual && band < self.shared;
                let values = channels * width + i32::from(has_angle);
                let logs = values * (i32::from(LOG_WIDTHS[band]) + i32::from(shape.size) * BIT);
                let mut offset = logs / 2 - values * FINE_OFFSET;
                if width == 2 {
                    offset += values * BIT / 4;
                }
                if *bits + offset < values * 2 * BIT {
                    offset += logs / 4;
                } else if *bits + offset < values * 3 * BIT {
                    offset += logs / 8;
                }
                let fine = (*bits + offset + values * BIT / 2) / (values * BIT);
                let most = Precision::MOST.min(*bits / shape.floor());
                precision.bits = fine.clamp(0, most);
                precision.is_last = precision.bits * values * BIT >= *bits + offset;
                *bits -= precision.bits * shape.floor();
            } else {
                // All there is to its shape is a sign.
                unused = (*bits - shape.floor()).max(0);
                *bits -= unused;
            }
            if unused > 0 {
                let more = (unused / shape.floor()).min(Precision::MOST - precision.bits);
                precision.bits += more;
                precision.is_last = more * shape.floor() >= unused - self.balance;
                unused -= more * shape.floor();
            }
            self.precision[band] = precision;
            self.balance = unused;
        }
        for band in self.coded..shape.bands.end {
            let bits = mem::take(&mut self.shapes[band]) / shape.floor();
            self.precision[band] = Precision {
                bits,
                is_last: bits < 1,
            };
        }
    }
}

/// How many values the bands have in a block of 2.5 ms.
fn between(bands: &Range<usize>) -> i32 {
    i32::from(EDGES[bands.end] - EDGES[bands.start])
}
