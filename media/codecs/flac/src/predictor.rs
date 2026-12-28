//! Predicts each sample from those before it (sections 9.2.5 and 9.2.6).

use alloc::vec::Vec;
use core::ops::{Add, Mul, Shl, Shr, Sub};

use crate::ErrorKind;
use crate::bits::Bits;
use crate::encoder::output::Output;
use crate::subframe::Sample;

/// How to predict a sample.
#[derive(Clone, Debug)]
pub(crate) struct Predictor {
    /// How many samples before it are used.
    order: usize,

    /// What each of those counts for, the earliest first. The last `order` are used.
    factors: [i32; Self::MOST],

    /// How many bits a factor takes.
    precision: u32,

    /// How far the sum is shifted to the right.
    shift: u32,

    /// Whether it is one of the five that need not be stored.
    is_fixed: bool,
}

impl Predictor {
    /// The highest order.
    const MOST: usize = 32;

    /// The largest shift that is allowed.
    const MOST_SHIFT: u32 = 15;

    /// One of the five that need not be stored (table 20).
    pub(crate) fn fixed(order: usize) -> Self {
        let used: &[i32] = match order {
            0 => &[],
            1 => &[1],
            2 => &[-1, 2],
            3 => &[1, -3, 3],
            _ => &[-1, 4, -6, 4],
        };
        let mut factors = [0; Self::MOST];
        factors[Self::MOST - used.len()..].copy_from_slice(used);
        Self {
            order: used.len(),
            factors,
            precision: 4,
            shift: 0,
            is_fixed: true,
        }
    }

    /// Reads one that is stored.
    pub(crate) fn read(bits: &mut Bits<'_>, order: usize) -> Result<Self, ErrorKind> {
        #[expect(clippy::cast_possible_truncation, reason = "it has four bits")]
        let precision = bits.take(4)? as u32 + 1;
        if precision == 16 {
            return Err(ErrorKind::Value("precision of the predictor"));
        }
        let shift = u32::try_from(bits.signed(5)?)
            .map_err(|_| ErrorKind::Value("shift of the predictor"))?;
        let mut factors = [0; Self::MOST];
        // The first one stored is for the sample just before.
        for factor in factors.iter_mut().rev().take(order) {
            *factor = i32::of(bits.signed(precision)?);
        }
        Ok(Self {
            order,
            factors,
            precision,
            shift,
            is_fixed: false,
        })
    }

    /// Appends what [`read`](Self::read) reads, which is nothing for one of the five.
    pub(crate) fn write(&self, output: &mut Output<'_>) {
        if self.is_fixed {
            return;
        }
        output.put(u64::from(self.precision - 1), 4);
        output.put(u64::from(self.shift), 5);
        for &factor in self.factors.iter().rev().take(self.order) {
            output.put_signed(factor.into(), self.precision);
        }
    }

    /// How many bits [`write`](Self::write) appends.
    pub(crate) fn stored_bits(&self) -> u64 {
        if self.is_fixed {
            0
        } else {
            4 + 5 + self.order as u64 * u64::from(self.precision)
        }
    }

    /// The number that stands for a channel stored with it (table 19).
    pub(crate) const fn code(&self) -> u64 {
        let first = if self.is_fixed { 8 } else { 31 };
        first + self.order as u64
    }

    /// How many samples before it are used.
    pub(crate) const fn order(&self) -> usize {
        self.order
    }

    /// One with these factors, the first of which is for the sample just before. They are rounded to numbers of
    /// `precision` bits. `None` if they are too large for that, or all are 0.
    pub(crate) fn rounded(factors: &[f64], precision: u32) -> Option<Self> {
        let largest = factors
            .iter()
            .fold(0.0_f64, |most, factor| most.max(factor.abs()));
        let limit = f64::from(1_i32.shl(precision - 1));
        // As large as they can get, and with the shift that the format has room for.
        let (shift, scale) = (0..=Self::MOST_SHIFT)
            .rev()
            .map(|shift| (shift, f64::from(1_i32.shl(shift))))
            .find(|(_, scale)| largest * scale < limit - 1.0)?;
        let mut rounded = [0; Self::MOST];
        let mut missed = 0.0;
        for (rounded, factor) in rounded.iter_mut().rev().zip(factors) {
            // What rounding one takes away, the next gets.
            let exact = factor * scale + missed;
            let half = if exact < 0.0 { -0.5 } else { 0.5 };
            let nearest = (exact + half).clamp(-limit, limit - 1.0);
            #[expect(clippy::cast_possible_truncation, reason = "it is within the limits")]
            let nearest = nearest as i32;
            *rounded = nearest;
            missed = exact - f64::from(nearest);
        }
        rounded.iter().any(|&factor| factor != 0).then_some(Self {
            order: factors.len(),
            factors: rounded,
            precision,
            shift,
            is_fixed: false,
        })
    }

    /// Puts into `out` how far each sample of `depth` bits after the first `order` is from what is predicted. Says
    /// whether FLAC can store all of these numbers.
    pub(crate) fn residual<T: Sample>(
        &self,
        samples: &[T],
        depth: u32,
        out: &mut Vec<i32>,
    ) -> bool {
        out.clear();
        if self.sum_bits(depth) <= 32 {
            self.residual_in::<T, i32>(samples, out)
        } else {
            self.residual_in::<T, i64>(samples, out)
        }
    }

    /// Does so with sums in a `Sum`.
    fn residual_in<T: Sample, Sum: Number>(&self, samples: &[T], out: &mut Vec<i32>) -> bool {
        let factors = self.factors.map(Sum::from);
        let shift = self.shift;
        macro_rules! by_order {
            ($($order:literal)*) => {
                match self.order {
                    $($order => {
                        let factors: &[Sum; $order] = factors.last_chunk().expect("invariant: there are 32");
                        all_residuals(samples, factors, shift, out)
                    })*
                    order => all_residuals(samples, &factors[Self::MOST - order..], shift, out),
                }
            };
        }
        by_order!(0 1 2 3 4 5 6 7 8 9 10 11 12)
    }

    /// How large a sum can get (appendix A.3).
    fn sum_bits(&self, depth: u32) -> u32 {
        depth + self.precision + self.order.max(1).next_power_of_two().ilog2()
    }

    /// Adds what is predicted to each number in `out` after the first `order`, which makes it a
    /// sample of `depth` bits.
    pub(crate) fn add<T: Sample>(&self, out: &mut [T], depth: u32) -> Result<(), ErrorKind> {
        if self.sum_bits(depth) <= 32 {
            self.add_in::<T, i32>(out, depth)
        } else {
            self.add_in::<T, i64>(out, depth)
        }
    }

    /// Does so with sums in a `Sum`. The orders that most files have get a loop of their own.
    fn add_in<T: Sample, Sum: Number>(&self, out: &mut [T], depth: u32) -> Result<(), ErrorKind> {
        let factors = self.factors.map(Sum::from);
        let shift = self.shift;
        macro_rules! by_order {
            ($($order:literal)*) => {
                match self.order {
                    $($order => {
                        let factors: &[Sum; $order] = factors.last_chunk().expect("invariant: there are 32");
                        add_all(out, factors, shift, depth)
                    })*
                    order => add_all(out, &factors[Self::MOST - order..], shift, depth),
                }
            };
        }
        by_order!(0 1 2 3 4 5 6 7 8 9 10 11 12)
    }
}

/// A number that predictions are summed in.
trait Number:
    Sample + Add<Output = Self> + Sub<Output = Self> + Mul<Output = Self> + Shr<u32, Output = Self>
{
    /// Whether FLAC can store this as a residual.
    fn is_residual(self) -> bool;
}

impl Number for i32 {
    /// If a sum fits into 32 bits by appendix A.3, it needs only 31, and so do all residuals.
    #[inline]
    fn is_residual(self) -> bool {
        true
    }
}

impl Number for i64 {
    #[inline]
    fn is_residual(self) -> bool {
        self.unsigned_abs() < 1 << 31
    }
}

/// Adds what is predicted from as many samples before as there are factors.
#[inline]
fn add_all<T: Sample, Sum: Number>(
    out: &mut [T],
    factors: &[Sum],
    shift: u32,
    depth: u32,
) -> Result<(), ErrorKind> {
    let half = 1_i64.shl(depth - 1);
    for at in factors.len()..out.len() {
        let before = &out[at - factors.len()..at];
        let sum = before
            .iter()
            .zip(factors)
            .fold(Sum::from(0), |sum, (&sample, &factor)| {
                sum + Sum::of(sample.into()) * factor
            });
        let sample = sum.shr(shift).into() + out[at].into();
        // It has to fit before the next one is predicted from it, or sums could overflow.
        if (sample + half).shr(depth) != 0 {
            return Err(ErrorKind::Range(0));
        }
        out[at] = T::of(sample);
    }
    Ok(())
}

/// Appends how far each sample is from what is predicted from as many before as there are factors. Says whether all of
/// these numbers fit.
#[inline]
fn all_residuals<T: Sample, Sum: Number>(
    samples: &[T],
    factors: &[Sum],
    shift: u32,
    out: &mut Vec<i32>,
) -> bool {
    let order = factors.len();
    let Some(count) = samples.len().checked_sub(order) else {
        return false;
    };
    out.resize(count, 0);
    let mut fits = true;
    for (at, out) in out.iter_mut().enumerate() {
        let part = &samples[at..=at + order];
        let sum = part
            .iter()
            .zip(factors)
            .fold(Sum::from(0), |sum, (&sample, &factor)| {
                sum + Sum::of(sample.into()) * factor
            });
        let residual = Sum::of(part[order].into()) - sum.shr(shift);
        fits &= residual.is_residual();
        *out = i32::of(residual.into());
    }
    fits
}
