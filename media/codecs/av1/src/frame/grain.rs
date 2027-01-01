//! Grain, which is added to a picture when it is shown.

use alloc::vec::Vec;

use media_picture::Layout;

use crate::bits::Bits;
use crate::{Error, Sequence};

/// What grain a frame gets when it is shown (`film_grain_params`). Frames that are predicted from it don't see any.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Grain {
    /// Where the random numbers start (`grain_seed`).
    pub seed: u16,

    /// How strong it is, depending on how bright a sample is (`point_y_value` and `point_y_scaling`). There are at most
    /// 14 points, from dark to bright.
    pub luma: Vec<GrainPoint>,

    /// The grain of the first color plane.
    pub cb: ColorGrain,

    /// The grain of the second color plane.
    pub cr: ColorGrain,

    /// Whether the color planes take the strengths of brightness (`chroma_scaling_from_luma`).
    pub is_from_luma: bool,

    /// By how many bits a strength is too high (`grain_scaling_minus_8` plus 8): 8 to 11.
    pub strength_shift: u8,

    /// How far away the samples are that the grain of a sample depends on (`ar_coeff_lag`): 0 to 3.
    pub reach: u8,

    /// How much it depends on each of them in brightness (`ar_coeffs_y_plus_128` minus 128), row by row.
    pub luma_weights: Vec<i8>,

    /// By how many bits these are too high (`ar_coeff_shift_minus_6` plus 6): 6 to 9.
    pub weight_shift: u8,

    /// By how many bits the random numbers are reduced (`grain_scale_shift`): 0 to 3.
    pub random_shift: u8,

    /// Whether the squares that the grain is made of overlap, so that no edges can be seen (`overlap_flag`).
    pub has_overlap: bool,

    /// Whether the samples stay in the limited range (`clip_to_restricted_range`).
    pub is_limited: bool,
}

/// How strong grain is at one brightness. It is in between for those between two points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct GrainPoint {
    /// The brightness, of 255.
    pub value: u8,

    /// How strong the grain is.
    pub strength: u8,
}

/// The grain of a color plane.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ColorGrain {
    /// How strong it is, depending on the mix of color and brightness below. There are at most 10 points.
    pub points: Vec<GrainPoint>,

    /// How much the grain of a sample depends on that of the ones near it (`ar_coeffs_cb_plus_128` minus 128), row by
    /// row. If there is grain in brightness, the last one is for that.
    pub weights: Vec<i8>,

    /// How much the sample itself counts (`cb_mult`).
    pub color_share: u8,

    /// How much the brightness there counts (`cb_luma_mult`).
    pub luma_share: u8,

    /// What is added to both (`cb_offset`).
    pub offset: u16,
}

impl Grain {
    /// Reads all of it.
    pub(crate) fn read(bits: &mut Bits<'_>, sequence: &Sequence, seed: u16) -> Result<Self, Error> {
        let luma = GrainPoint::read_all(bits, 14)?;
        let is_from_luma = !sequence.is_gray() && bits.flag()?;
        let has_dark_color = sequence.layout == Layout::Yuv420 && luma.is_empty();
        let (mut cb, mut cr) = (ColorGrain::default(), ColorGrain::default());
        if !sequence.is_gray() && !is_from_luma && !has_dark_color {
            cb.points = GrainPoint::read_all(bits, 10)?;
            cr.points = GrainPoint::read_all(bits, 10)?;
        }
        if sequence.layout == Layout::Yuv420 && cb.points.is_empty() != cr.points.is_empty() {
            return Err(Error::Value("num_cr_points"));
        }
        let strength_shift = bits.byte(2)? + 8;
        let reach = bits.byte(2)?;
        let mut count = 2 * reach * (reach + 1);
        let mut luma_weights = Vec::new();
        if !luma.is_empty() {
            luma_weights = Self::read_weights(bits, count)?;
            count += 1;
        }
        for color in [&mut cb, &mut cr] {
            if is_from_luma || !color.points.is_empty() {
                color.weights = Self::read_weights(bits, count)?;
            }
        }
        let weight_shift = bits.byte(2)? + 6;
        let random_shift = bits.byte(2)?;
        for color in [&mut cb, &mut cr] {
            if !color.points.is_empty() {
                color.color_share = bits.byte(8)?;
                color.luma_share = bits.byte(8)?;
                color.offset = bits.short(9)?;
            }
        }
        Ok(Self {
            seed,
            luma,
            cb,
            cr,
            is_from_luma,
            strength_shift,
            reach,
            luma_weights,
            weight_shift,
            random_shift,
            has_overlap: bits.flag()?,
            is_limited: bits.flag()?,
        })
    }

    fn read_weights(bits: &mut Bits<'_>, count: u8) -> Result<Vec<i8>, Error> {
        let weight = |_| Ok(bits.byte(8)?.wrapping_sub(128).cast_signed());
        (0..count).map(weight).collect()
    }
}

impl GrainPoint {
    /// Reads a list of them, of which there may be `most`.
    fn read_all(bits: &mut Bits<'_>, most: u8) -> Result<Vec<Self>, Error> {
        let count = bits.byte(4)?;
        if count > most {
            return Err(Error::Value("number of grain points"));
        }
        let mut points = Vec::<Self>::new();
        for _ in 0..count {
            let point = Self {
                value: bits.byte(8)?,
                strength: bits.byte(8)?,
            };
            if points.last().is_some_and(|last| last.value >= point.value) {
                return Err(Error::Value("order of grain points"));
            }
            points.push(point);
        }
        Ok(points)
    }
}
