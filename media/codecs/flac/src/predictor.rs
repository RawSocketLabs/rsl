//! Predicts each sample from those before it (sections 9.2.5 and 9.2.6).

use core::ops::{Add, Mul, Shl, Shr};

use crate::ErrorKind;
use crate::bits::Bits;
use crate::subframe::Sample;

/// How to predict a sample.
pub(crate) struct Predictor {
    /// How many samples before it are used.
    order: usize,

    /// What each of those counts for, the earliest first. The last `order` are used.
    factors: [i32; Self::MOST],

    /// How many bits a factor takes.
    precision: u32,

    /// How far the sum is shifted to the right.
    shift: u32,
}

impl Predictor {
    /// The highest order.
    const MOST: usize = 32;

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
        })
    }

    /// Adds what is predicted to each number in `out` after the first `order`, which makes it a
    /// sample of `depth` bits.
    pub(crate) fn add<T: Sample>(&self, out: &mut [T], depth: u32) -> Result<(), ErrorKind> {
        // How large a sum can get (appendix A.3).
        let sum_bits = depth + self.precision + self.order.max(1).next_power_of_two().ilog2();
        if sum_bits <= 32 {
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
trait Number: Sample + Add<Output = Self> + Mul<Output = Self> + Shr<u32, Output = Self> {}

impl Number for i32 {}
impl Number for i64 {}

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
