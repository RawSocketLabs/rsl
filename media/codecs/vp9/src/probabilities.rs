//! Probability updates in the compressed header (sections 6.3.2 to 6.3.17).

#[cfg(test)]
mod tests;

use crate::boolean::Boolean;
use crate::defaults::INVERSE;
use crate::{Coding, Error, Frame, FrameKind, ReferenceMode, TransformMode};

/// Three adaptive nodes for each combination of coefficient band and neighbor context.
pub(super) type Bands<T = u8> = [[[T; 3]; 6]; 6];

/// Transform size, plane type and prediction type for the coefficient probabilities or counts.
pub(super) type Coefficients<T> = [[[Bands<T>; 2]; 2]; 4];

/// Tables shared by all tiles. A byte gives the probability of the zero branch in units
/// of 1/256. The same shape holds the two branch counts used in backward adaptation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Probabilities<T = u8> {
    /// Transform size by largest allowed size and surrounding transforms.
    pub(crate) tx: [[[T; 3]; 2]; 4],

    /// Coefficient trees by size, plane type, prediction type, band and context.
    pub(crate) coefficient: Coefficients<T>,

    /// Whether a block has no residuals.
    pub(crate) skip: [T; 3],

    /// Inter prediction mode given neighboring motion.
    pub(crate) inter_mode: [[T; 3]; 7],

    /// Interpolation filter given neighboring filters.
    pub(crate) filter: [[T; 2]; 4],

    /// Inter prediction given neighboring prediction types.
    pub(crate) is_inter: [T; 4],

    /// Compound prediction given neighboring references.
    pub(crate) compound: [T; 5],

    /// Which one of three references to use.
    pub(crate) single_reference: [[T; 2]; 5],

    /// Which of two references to pair with the fixed reference.
    pub(crate) compound_reference: [T; 5],

    /// Luma mode of intra blocks in an inter frame, by size group.
    pub(crate) luma: [[T; 9]; 4],

    /// Chroma mode given the luma mode.
    pub(crate) chroma: [[T; 9]; 10],

    /// Block subdivision given size and neighbors.
    pub(crate) partition: [[T; 3]; 16],

    /// Which components of the motion vector are nonzero.
    pub(crate) joint: [T; 3],

    /// Sign of each component.
    pub(crate) sign: [T; 2],

    /// Magnitude class.
    pub(crate) class: [[T; 10]; 2],

    /// Offset bit within class zero.
    pub(crate) small: [T; 2],

    /// Offset bits above class zero.
    pub(crate) bits: [[T; 10]; 2],

    /// Fractional offset within class zero.
    pub(crate) small_fraction: [[[T; 3]; 2]; 2],

    /// Fractional offset above class zero.
    pub(crate) fraction: [[T; 3]; 2],

    /// Eighth-sample bit within class zero.
    pub(crate) small_precise: [T; 2],

    /// Eighth-sample bit above class zero.
    pub(crate) precise: [T; 2],
}

impl Probabilities {
    /// Apply the updates to a working copy. No saved context is changed on a short partition.
    pub(crate) fn read(&mut self, frame: &Frame<'_>) -> Result<Coding, Error> {
        let mut b = Boolean::new(frame.compressed)?;
        let transforms = TransformMode::read(&mut b, frame.quantizer.is_lossless())?;
        if transforms == TransformMode::Select {
            for (size, rows) in self.tx.iter_mut().enumerate().skip(1) {
                for row in rows {
                    b.update(&mut row[..size])?;
                }
            }
        }
        for size in &mut self.coefficient[..=transforms.last()] {
            if b.bit()? {
                for bands in size.as_flattened_mut() {
                    for (band, rows) in bands.iter_mut().enumerate() {
                        let count = if band == 0 { 3 } else { 6 };
                        b.update(rows[..count].as_flattened_mut())?;
                    }
                }
            }
        }
        b.update(&mut self.skip)?;
        let references = if let FrameKind::Inter(inter) = frame.kind {
            b.update(self.inter_mode.as_flattened_mut())?;
            if inter.filter.is_none() {
                b.update(self.filter.as_flattened_mut())?;
            }
            b.update(&mut self.is_inter)?;
            let mode = ReferenceMode::read(&mut b, inter)?;
            if mode == ReferenceMode::Select {
                b.update(&mut self.compound)?;
            }
            if mode != ReferenceMode::Compound {
                b.update(self.single_reference.as_flattened_mut())?;
            }
            if mode != ReferenceMode::Single {
                b.update(&mut self.compound_reference)?;
            }
            b.update(self.luma.as_flattened_mut())?;
            b.update(self.partition.as_flattened_mut())?;
            self.motion(&mut b, inter.is_precise)?;
            Some(mode)
        } else {
            None
        };
        b.finish()?;
        Ok(Coding {
            transforms,
            references,
        })
    }

    /// First the integer parts of both components, then the fractions, then eighths.
    fn motion(&mut self, b: &mut Boolean<'_>, precise: bool) -> Result<(), Error> {
        b.replace(&mut self.joint)?;
        for i in 0..2 {
            b.replace(core::slice::from_mut(&mut self.sign[i]))?;
            b.replace(&mut self.class[i])?;
            b.replace(core::slice::from_mut(&mut self.small[i]))?;
            b.replace(&mut self.bits[i])?;
        }
        for i in 0..2 {
            b.replace(self.small_fraction[i].as_flattened_mut())?;
            b.replace(&mut self.fraction[i])?;
        }
        if precise {
            for i in 0..2 {
                b.replace(core::slice::from_mut(&mut self.small_precise[i]))?;
                b.replace(core::slice::from_mut(&mut self.precise[i]))?;
            }
        }
        Ok(())
    }
}

impl Boolean<'_> {
    /// Motion updates replace a probability with an odd number.
    fn replace(&mut self, row: &mut [u8]) -> Result<(), Error> {
        for p in row {
            if self.read(252)? {
                *p = 2 * self.literal(7)? + 1;
            }
        }
        Ok(())
    }

    /// All other updates are relative to the probability in the selected context.
    fn update(&mut self, row: &mut [u8]) -> Result<(), Error> {
        for p in row {
            if self.read(252)? {
                *p = remap(*p, self.change()?);
            }
        }
        Ok(())
    }

    /// The last 191 values use a truncated binary code (section 6.3.4).
    fn change(&mut self) -> Result<u8, Error> {
        if !self.bit()? {
            return self.literal(4);
        }
        if !self.bit()? {
            return Ok(16 + self.literal(4)?);
        }
        if !self.bit()? {
            return Ok(32 + self.literal(5)?);
        }
        let v = self.literal(7)?;
        if v < 65 {
            Ok(v + 64)
        } else {
            Ok(2 * v - 1 + u8::from(self.bit()?))
        }
    }
}

/// Reflect about the midpoint so that the recentering step only needs centers up to 127.
fn remap(p: u8, change: u8) -> u8 {
    let v = INVERSE[usize::from(change)];
    let center = (p - 1).min(255 - p);
    let offset = if v > 2 * center {
        v
    } else if v & 1 != 0 {
        center - v.div_ceil(2)
    } else {
        center + v / 2
    };
    if p <= 128 { 1 + offset } else { 255 - offset }
}
