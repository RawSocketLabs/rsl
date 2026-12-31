//! What many pictures have in common.

use alloc::vec::Vec;

use media_picture::{Edges, Format, Layout, Range, Siting};

use crate::bits::Bits;
use crate::scaling::Fallback;
use crate::{Error, Scaling, Usability};

/// What all pictures from one IDR picture to the next have in common (a sequence parameter set, section 7.3.2.1).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a flag of the standard"
)]
pub struct SequenceSet {
    /// Its number, from 0 to 31, by which picture parameter sets name it.
    pub id: u8,

    /// Which parts of the standard are used (`profile_idc`): 66 for Baseline, 77 for Main, 88 for Extended and 100 for
    /// High, as most video has, or another number with more bits or finer color.
    pub profile: u8,

    /// More about that. The highest bit is `constraint_set0_flag`.
    pub constraints: u8,

    /// How much a decoder has to be able to do (`level_idc`): 41 for level 4.1.
    pub level: u8,

    /// Which planes the pictures have.
    pub layout: Layout,

    /// Whether the planes are stored one after the other, each of them like a gray picture. Only for
    /// [`Layout::Yuv444`].
    pub has_separate_planes: bool,

    /// How many bits a sample of brightness has, from 8 to 14.
    pub luma_bits: u8,

    /// How many bits a sample of color has, from 8 to 14.
    pub chroma_bits: u8,

    /// Whether macroblocks with the finest quantizer are stored without any loss
    /// (`qpprime_y_zero_transform_bypass_flag`).
    pub has_lossless: bool,

    /// How coarsely each frequency is stored, if the sequence says so. Otherwise all are alike.
    pub scaling: Option<Scaling>,

    /// How many bits of its number each slice has (`log2_max_frame_num`), from 4 to 16.
    pub frame_num_bits: u8,

    /// How to know in which order pictures are shown.
    pub order: Order,

    /// How many frames can be needed at once for others that follow (`max_num_ref_frames`), up to 16, and fewer for
    /// large ones.
    pub references: u8,

    /// Whether the numbers of frames may have gaps, as when some were left out on purpose.
    pub has_gaps: bool,

    /// How many macroblocks a row has. Each has 16 by 16 samples of brightness.
    pub width: u32,

    /// How many macroblocks a column of a whole frame has.
    pub height: u32,

    /// Whether pictures can be interlaced, and how.
    pub interlacing: Interlacing,

    /// Whether motion that is not stored is taken from the corners of a macroblock alone
    /// (`direct_8x8_inference_flag`).
    pub has_coarse_direct: bool,

    /// How many samples of brightness on each side of a frame are not to be shown.
    pub hidden: Edges,

    /// What a player should know, if anything is said about it.
    pub usability: Option<Usability>,
}

/// How to know in which order pictures are shown (`pic_order_cnt_type`, section 8.2.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Order {
    /// 0: each slice has the lowest bits of its place.
    Stored {
        /// How many bits that are, from 4 to 16.
        bits: u8,
    },

    /// 1: it follows from the number of the frame, and slices can only say how it differs.
    Expected {
        /// Whether slices never say that it does (`delta_pic_order_always_zero_flag`).
        is_exact: bool,

        /// Added for pictures that no other needs.
        for_unneeded: i32,

        /// Added for the bottom field of a frame.
        for_bottom: i32,

        /// How much later each frame is shown than the one before it, for those that others need. After the last one,
        /// the first follows again.
        cycle: Vec<i32>,
    },

    /// 2: they are shown in the order in which they are stored.
    AsStored,
}

/// Whether pictures can be interlaced, and how.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Interlacing {
    /// All are whole frames.
    None,

    /// Each picture is a frame or one of its two fields.
    Pictures,

    /// In frames, also each pair of macroblocks can be stored as fields (`mb_adaptive_frame_field_flag`).
    Macroblocks,
}

impl SequenceSet {
    /// Macroblocks in the largest pictures of any level, which is 6.2 (table A-1).
    const MOST_MACROBLOCKS: u64 = 139_264;

    /// Macroblocks in all pictures that a decoder has to keep at once at that level (`MaxDpbMbs`).
    const MOST_KEPT: u32 = 696_320;

    /// The number of one that may be broken after it.
    pub(crate) fn id(payload: &[u8]) -> Result<u8, Error> {
        let mut bits = Bits::new(payload)?;
        // The profile, the constraints and the level.
        bits.take(24)?;
        Self::read_id(&mut bits)
    }

    fn read_id(bits: &mut Bits<'_>) -> Result<u8, Error> {
        bits.small(31, "seq_parameter_set_id")
    }

    /// Bytes that `payload` has after the first one of the unit.
    pub(crate) fn read(payload: &[u8]) -> Result<Self, Error> {
        let mut bits = Bits::new(payload)?;
        let profile = bits.byte(8)?;
        let constraints = bits.byte(8)?;
        let level = bits.byte(8)?;
        let id = Self::read_id(&mut bits)?;
        let samples = Samples::read(profile, &mut bits)?;
        let frame_num_bits = 4 + bits.small(12, "log2_max_frame_num_minus4")?;
        let order = Order::read(&mut bits)?;
        let references = bits.small(16, "max_num_ref_frames")?;
        let has_gaps = bits.flag()?;
        let width = bits.number("pic_width_in_mbs_minus1")?;
        let map_height = bits.number("pic_height_in_map_units_minus1")?;
        let interlacing = Interlacing::read(&mut bits)?;
        let has_coarse_direct = bits.flag()?;
        if interlacing != Interlacing::None && !has_coarse_direct {
            return Err(Error::Value("direct_8x8_inference_flag"));
        }
        // The largest number is 2^32 - 2.
        let width = width + 1;
        let height = (map_height + 1).saturating_mul(interlacing.fields());
        Self::check_size(width, height)?;
        if u32::from(references) > Self::MOST_KEPT / (width * height) {
            return Err(Error::Value("max_num_ref_frames"));
        }
        let hidden = if bits.flag()? {
            let step = samples.layout.step(1);
            let step = (step.0, step.1 * interlacing.fields());
            read_hidden(&mut bits, step, (width * 16, height * 16))?
        } else {
            Edges::default()
        };
        let usability = if bits.flag()? {
            Some(Usability::read(&mut bits, references)?)
        } else {
            None
        };
        bits.finish()?;
        Ok(Self {
            id,
            profile,
            constraints,
            level,
            layout: samples.layout,
            has_separate_planes: samples.has_separate_planes,
            luma_bits: samples.luma_bits,
            chroma_bits: samples.chroma_bits,
            has_lossless: samples.has_lossless,
            scaling: samples.scaling,
            frame_num_bits,
            order,
            references,
            has_gaps,
            width,
            height,
            interlacing,
            has_coarse_direct,
            hidden,
            usability,
        })
    }

    /// Refuses pictures that are too large for every level: section A.3.1, f to h.
    pub(crate) fn check_size(width: u32, height: u32) -> Result<(), Error> {
        let (long, short) = (width.max(height).into(), width.min(height).into());
        let is_small =
            u64::checked_mul(long, short).is_some_and(|all| all <= Self::MOST_MACROBLOCKS);
        let is_short =
            u64::checked_mul(long, long).is_some_and(|all| all <= 8 * Self::MOST_MACROBLOCKS);
        if is_small && is_short {
            Ok(())
        } else {
            Err(Error::TooLarge(width, height))
        }
    }

    /// What a decoded picture is like.
    #[must_use]
    pub fn format(&self) -> Format {
        let Edges {
            left,
            right,
            top,
            bottom,
        } = self.hidden;
        let width = self.width * 16 - left - right;
        let height = self.height * 16 - top - bottom;
        let mut format = Format::new(width, height, self.layout, self.luma_bits);
        format.chroma_bits = if self.has_separate_planes {
            self.luma_bits
        } else {
            self.chroma_bits
        };
        format.siting = match (self.layout, &self.usability) {
            (Layout::Yuv420, Some(usability)) => usability.siting,
            (Layout::Yuv420, None) => Siting::Left,
            (Layout::Yuv422, _) => Siting::TopLeft,
            _ => Siting::Unspecified,
        };
        // Without a word about it, the range is limited: section E.2.1.
        format.color.range = Range::Limited;
        if let Some(usability) = &self.usability {
            format.color = usability.color;
        }
        format
    }

    /// How far below 0 a quantizer can be (`QpBdOffsetY`): 6 for each bit over 8.
    pub(crate) fn quantizer_offset(&self) -> i8 {
        6 * (self.luma_bits - 8).cast_signed()
    }

    /// How many lists of a parameter set are for blocks of 8x8, if it has some.
    pub(crate) fn eights(&self) -> usize {
        Samples::eights(self.layout)
    }
}

/// How samples are stored. Only the High profiles say anything about it.
struct Samples {
    layout: Layout,
    has_separate_planes: bool,
    luma_bits: u8,
    chroma_bits: u8,
    has_lossless: bool,
    scaling: Option<Scaling>,
}

impl Samples {
    fn read(profile: u8, bits: &mut Bits<'_>) -> Result<Self, Error> {
        if !matches!(
            profile,
            44 | 83 | 86 | 100 | 110 | 118 | 122 | 128 | 134 | 135 | 138 | 139 | 244
        ) {
            return Ok(Self {
                layout: Layout::Yuv420,
                has_separate_planes: false,
                luma_bits: 8,
                chroma_bits: 8,
                has_lossless: false,
                scaling: None,
            });
        }
        let layout = match bits.number("chroma_format_idc")? {
            0 => Layout::Gray,
            1 => Layout::Yuv420,
            2 => Layout::Yuv422,
            3 => Layout::Yuv444,
            _ => return Err(Error::Value("chroma_format_idc")),
        };
        let has_separate_planes = layout == Layout::Yuv444 && bits.flag()?;
        let luma_bits = 8 + bits.small(6, "bit_depth_luma_minus8")?;
        let chroma_bits = 8 + bits.small(6, "bit_depth_chroma_minus8")?;
        let has_lossless = bits.flag()?;
        let scaling = if bits.flag()? {
            let eights = Self::eights(layout);
            Some(Scaling::read(bits, eights, Fallback::Default)?)
        } else {
            None
        };
        Ok(Self {
            layout,
            has_separate_planes,
            luma_bits,
            chroma_bits,
            has_lossless,
            scaling,
        })
    }

    fn eights(layout: Layout) -> usize {
        if layout == Layout::Yuv444 { 6 } else { 2 }
    }
}

impl Order {
    fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        Ok(match bits.number("pic_order_cnt_type")? {
            0 => Self::Stored {
                bits: 4 + bits.small(12, "log2_max_pic_order_cnt_lsb_minus4")?,
            },
            1 => Self::Expected {
                is_exact: bits.flag()?,
                for_unneeded: bits.signed("offset_for_non_ref_pic")?,
                for_bottom: bits.signed("offset_for_top_to_bottom_field")?,
                cycle: {
                    let count = bits.small(255, "num_ref_frames_in_pic_order_cnt_cycle")?;
                    let offsets = (0..count).map(|_| bits.signed("offset_for_ref_frame"));
                    offsets.collect::<Result<_, _>>()?
                },
            },
            2 => Self::AsStored,
            _ => return Err(Error::Value("pic_order_cnt_type")),
        })
    }
}

impl Interlacing {
    fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        let is_never = bits.flag()?;
        Ok(if is_never {
            Self::None
        } else if bits.flag()? {
            Self::Macroblocks
        } else {
            Self::Pictures
        })
    }

    /// How many rows of macroblocks in a frame go with one in what the height counts, which is a field if pictures can
    /// be fields.
    fn fields(self) -> u32 {
        if self == Self::None { 1 } else { 2 }
    }
}

/// Reads how much of a frame is not shown, in steps of so many samples, out of so many samples in all.
fn read_hidden(bits: &mut Bits<'_>, steps: (u32, u32), size: (u32, u32)) -> Result<Edges, Error> {
    const NAME: &str = "frame_crop_offsets";
    let mut read = |step: u32| {
        let offset = bits.number(NAME)?;
        offset.checked_mul(step).ok_or(Error::Value(NAME))
    };
    let hidden = Edges {
        left: read(steps.0)?,
        right: read(steps.0)?,
        top: read(steps.1)?,
        bottom: read(steps.1)?,
    };
    // At least one sample has to be left.
    let is_less = |one: u32, other: u32, all| one.checked_add(other).is_some_and(|sum| sum < all);
    if is_less(hidden.left, hidden.right, size.0) && is_less(hidden.top, hidden.bottom, size.1) {
        Ok(hidden)
    } else {
        Err(Error::Value(NAME))
    }
}
