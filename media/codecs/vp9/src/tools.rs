//! Parameters used by the blocks of a frame (sections 6.2.8 to 6.2.12).

use crate::Error;
use crate::bits::Bits;

/// How to smooth block edges. Changes to the deltas persist even across frames that do not use them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoopFilter {
    /// Base strength, from 0 to 63. Zero disables this filter.
    pub level: u8,

    /// Sharpness, from 0 to 7.
    pub sharpness: u8,

    /// Whether the reference and mode affect the strength.
    pub uses_deltas: bool,

    /// Adjustments for intra, last, golden and alternate, in that order.
    pub reference: [i8; 4],

    /// Adjustments for zero motion and for the other motion modes.
    pub mode: [i8; 2],
}

impl LoopFilter {
    /// The delta values installed by `setup_past_independence` (section 7.2).
    pub(crate) const INITIAL: Self = Self {
        level: 0,
        sharpness: 0,
        uses_deltas: true,
        reference: [1, 0, -1, -1],
        mode: [0; 2],
    };

    pub(crate) fn update(&mut self, bits: &mut Bits<'_>) -> Result<(), Error> {
        self.level = bits.byte(6)?;
        self.sharpness = bits.byte(3)?;
        self.uses_deltas = bits.flag()?;
        if self.uses_deltas && bits.flag()? {
            for delta in self.reference.iter_mut().chain(&mut self.mode) {
                if bits.flag()? {
                    *delta = bits.signed(6)?;
                }
            }
        }
        Ok(())
    }
}

/// Quantizer indexes before adjustments for segments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Quantizer {
    /// The base index, also used for luma AC coefficients.
    pub base: u8,

    /// Adjustment for luma DC.
    pub luma_dc: i8,

    /// Adjustment for chroma DC.
    pub chroma_dc: i8,

    /// Adjustment for chroma AC.
    pub chroma_ac: i8,
}

impl Quantizer {
    pub(crate) fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        let base = bits.byte(8)?;
        let mut delta = || if bits.flag()? { bits.signed(4) } else { Ok(0) };
        Ok(Self {
            base,
            luma_dc: delta()?,
            chroma_dc: delta()?,
            chroma_ac: delta()?,
        })
    }

    /// Whether this frame uses the reversible 4 by 4 transform (`Lossless`).
    #[must_use]
    pub const fn is_lossless(self) -> bool {
        self.base == 0 && self.luma_dc == 0 && self.chroma_dc == 0 && self.chroma_ac == 0
    }
}

/// What changes for blocks in a particular segment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Segment {
    /// Quantizer index or adjustment.
    pub quantizer: Option<i16>,

    /// Loop filter level or adjustment.
    pub filter: Option<i8>,

    /// Forced reference, from 0 (intra) to 3 (alternate).
    pub reference: Option<u8>,

    /// Whether all residual coefficients are zero and inter blocks use zero motion.
    pub is_skipped: bool,
}

/// How blocks are assigned to segments and what each segment does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Segmentation {
    /// Whether the frame uses the segment settings. An inactive frame can still pass them on.
    pub is_enabled: bool,

    /// Probabilities for a new segment map, or `None` to retain the map.
    pub tree: Option<[u8; 7]>,

    /// Probabilities for predicting segment IDs from the previous map, when used.
    pub prediction: Option<[u8; 3]>,

    /// Whether the settings were sent with this frame.
    pub updates_data: bool,

    /// Whether the quantizers and filter levels replace the base values instead of adjusting them.
    pub is_absolute: bool,

    /// Settings retained until replaced or reset.
    pub segments: [Segment; 8],
}

impl Segmentation {
    pub(crate) fn update(&mut self, bits: &mut Bits<'_>) -> Result<(), Error> {
        self.is_enabled = bits.flag()?;
        self.tree = None;
        self.prediction = None;
        if self.is_enabled && bits.flag()? {
            self.tree = Some(probabilities(bits)?);
            if bits.flag()? {
                self.prediction = Some(probabilities(bits)?);
            }
        }
        self.updates_data = self.is_enabled && bits.flag()?;
        if self.updates_data {
            self.is_absolute = bits.flag()?;
            for segment in &mut self.segments {
                *segment = Segment::read(bits, self.is_absolute)?;
            }
        }
        Ok(())
    }
}

impl Segment {
    fn read(bits: &mut Bits<'_>, absolute: bool) -> Result<Self, Error> {
        let mut feature = |count| {
            if !bits.flag()? {
                return Ok(None);
            }
            let value = i16::from(bits.byte(count)?);
            let negative = bits.flag()?;
            if absolute && negative {
                return Err(Error::Value("feature_sign"));
            }
            Ok(Some(if negative { -value } else { value }))
        };
        let quantizer = feature(8)?;
        let filter = feature(6)?.map(|v| v.to_le_bytes()[0].cast_signed());
        let reference = bits.flag()?.then(|| bits.byte(2)).transpose()?;
        Ok(Self {
            quantizer,
            filter,
            reference,
            is_skipped: bits.flag()?,
        })
    }
}

/// A probability that was not sent has value 255, even if one was sent in an earlier frame.
fn probabilities<const N: usize>(bits: &mut Bits<'_>) -> Result<[u8; N], Error> {
    let mut values = [255; N];
    for value in &mut values {
        if bits.flag()? {
            *value = bits.byte(8)?;
        }
    }
    Ok(values)
}
