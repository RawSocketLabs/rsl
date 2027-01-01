//! Decodes one channel of a frame (section 9.2).

use core::ops::Shl;

use crate::ErrorKind;
use crate::bits::Bits;
use crate::predictor::Predictor;
use crate::residual;

/// How one channel is stored.
pub(crate) struct Subframe {
    kind: Kind,

    /// How many bits each sample is stored with.
    depth: u32,

    /// How many more bits each has, which are all zero.
    wasted: u32,
}

/// How the samples are stored (table 19).
enum Kind {
    /// All are the same.
    Constant,

    /// As they are.
    Verbatim,

    /// As the differences from what one of five rules predicts.
    Fixed(usize),

    /// As the differences from what the factors given predict of this many samples before.
    Linear(usize),
}

/// A number that a sample is computed in. 32 bits do for all but the difference of two samples with
/// 32 bits.
pub(crate) trait Sample: Copy + Into<i64> + From<i32> {
    /// Of a number that is known to fit.
    fn of(value: i64) -> Self;
}

impl Sample for i32 {
    #[inline]
    #[expect(clippy::cast_possible_truncation, reason = "callers check the size")]
    fn of(value: i64) -> Self {
        value as Self
    }
}

impl Sample for i64 {
    #[inline]
    fn of(value: i64) -> Self {
        value
    }
}

impl Subframe {
    /// Reads the header of a channel, whose samples have `depth` bits: 4 to 33.
    pub(crate) fn read(bits: &mut Bits<'_>, depth: u32) -> Result<Self, ErrorKind> {
        if bits.flag()? {
            return Err(ErrorKind::Value("first bit of a subframe"));
        }
        #[expect(clippy::cast_possible_truncation, reason = "it has six bits")]
        let code = bits.take(6)? as usize;
        let kind = match code {
            0 => Kind::Constant,
            1 => Kind::Verbatim,
            8..=12 => Kind::Fixed(code - 8),
            32.. => Kind::Linear(code - 31),
            _ => return Err(ErrorKind::Value("type of a subframe")),
        };
        let wasted = if bits.flag()? {
            // The most is one less than `depth`, and one less than the number is stored.
            let stored = bits.zeros(depth - 2)?;
            stored.ok_or(ErrorKind::Value("wasted bits"))? + 1
        } else {
            0
        };
        Ok(Self {
            kind,
            depth: depth - wasted,
            wasted,
        })
    }

    /// Reads all samples of the channel, one for each in `out`.
    pub(crate) fn decode<T: Sample>(
        &self,
        bits: &mut Bits<'_>,
        out: &mut [T],
    ) -> Result<(), ErrorKind> {
        match self.kind {
            Kind::Constant => out.fill(T::of(bits.signed(self.depth)?)),
            Kind::Verbatim => self.stored(bits, out)?,
            Kind::Fixed(order) => {
                self.first(bits, out, order)?;
                residual::read(bits, out, order)?;
                Predictor::fixed(order).add(out, self.depth)?;
            }
            Kind::Linear(order) => {
                self.first(bits, out, order)?;
                let predictor = Predictor::read(bits, order)?;
                residual::read(bits, out, order)?;
                predictor.add(out, self.depth)?;
            }
        }
        if self.wasted > 0 {
            for sample in out {
                *sample = T::of((*sample).into().shl(self.wasted));
            }
        }
        Ok(())
    }

    /// Reads the samples that nothing can be predicted for, as there are not enough before them.
    fn first<T: Sample>(
        &self,
        bits: &mut Bits<'_>,
        out: &mut [T],
        order: usize,
    ) -> Result<(), ErrorKind> {
        let first = out
            .get_mut(..order)
            .ok_or(ErrorKind::Value("order of the predictor"))?;
        self.stored(bits, first)
    }

    /// Reads samples that are stored as they are.
    fn stored<T: Sample>(&self, bits: &mut Bits<'_>, out: &mut [T]) -> Result<(), ErrorKind> {
        for sample in out {
            *sample = T::of(bits.signed(self.depth)?);
        }
        Ok(())
    }
}
