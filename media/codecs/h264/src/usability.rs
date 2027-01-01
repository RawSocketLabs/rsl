//! What a player should know.

use media_picture::{Color, Range, Siting};

use crate::Error;
use crate::bits::Bits;

/// What a player should know besides the samples (video usability information, annex E). All of it is optional.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Usability {
    /// How wide and how high a sample is to be shown, next to each other: 1 and 1 for a square. `None` if that is
    /// not known.
    pub aspect: Option<(u16, u16)>,

    /// Whether a screen may cut off the edges of the picture (`overscan_appropriate_flag`).
    pub can_overscan: Option<bool>,

    /// What the values of samples mean.
    pub color: Color,

    /// Where the samples of color are, if there are fewer of them both ways: in a whole frame, or in a top field.
    pub siting: Siting,

    /// How long pictures are shown. `None` if that is not known, also if one of its numbers is 0, which none may be.
    pub timing: Option<Timing>,

    /// Whether the hypothetical reference decoder can delay decoding on buffer underflow
    /// (`low_delay_hrd_flag`). Absent when neither set of HRD parameters is present.
    pub low_delay_hrd: Option<bool>,

    /// How many pictures a decoder has to hold back.
    pub buffering: Option<Buffering>,
}

/// How long pictures are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Timing {
    /// How many units of time a tick has. A field lasts for one tick, and a frame for two.
    pub units: u32,

    /// How many units a second has.
    pub scale: u32,

    /// Whether all of them last equally long.
    pub is_fixed: bool,
}

/// How many pictures a decoder has to hold back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Buffering {
    /// How many frames can come before one that is shown earlier (`max_num_reorder_frames`).
    pub reordered: u8,

    /// How many frames it has to have room for (`max_dec_frame_buffering`), up to 16. If the stream says fewer than it
    /// needs at once for others, which it may not, these are as many as it needs.
    pub held: u8,
}

impl Usability {
    /// `references` is how many frames can be needed at once for others.
    pub(crate) fn read(bits: &mut Bits<'_>, references: u8) -> Result<Self, Error> {
        let aspect = if bits.flag()? {
            read_aspect(bits)?
        } else {
            None
        };
        let can_overscan = if bits.flag()? {
            Some(bits.flag()?)
        } else {
            None
        };
        let color = read_color(bits)?;
        let siting = if bits.flag()? {
            let siting = read_siting(bits)?;
            read_siting(bits)?;
            siting
        } else {
            Siting::Left
        };
        let timing = if bits.flag()? {
            Timing::read(bits)?
        } else {
            None
        };
        let has_unit_rate = bits.flag()?;
        if has_unit_rate {
            skip_rate(bits)?;
        }
        let has_slice_rate = bits.flag()?;
        if has_slice_rate {
            skip_rate(bits)?;
        }
        let low_delay_hrd = if has_unit_rate || has_slice_rate {
            Some(bits.flag()?)
        } else {
            None
        };

        // pic_struct_present_flag
        bits.flag()?;
        let buffering = if bits.flag()? {
            Some(Buffering::read(bits, references)?)
        } else {
            None
        };
        Ok(Self {
            aspect,
            can_overscan,
            color,
            siting,
            timing,
            low_delay_hrd,
            buffering,
        })
    }
}

impl Timing {
    fn read(bits: &mut Bits<'_>) -> Result<Option<Self>, Error> {
        let timing = Self {
            units: bits.take(32)?,
            scale: bits.take(32)?,
            is_fixed: bits.flag()?,
        };
        Ok((timing.units > 0 && timing.scale > 0).then_some(timing))
    }
}

impl Buffering {
    fn read(bits: &mut Bits<'_>, references: u8) -> Result<Self, Error> {
        // motion_vectors_over_pic_boundaries_flag
        bits.flag()?;
        for name in [
            "max_bytes_per_pic_denom",
            "max_bits_per_mb_denom",
            "log2_max_mv_length_horizontal",
            "log2_max_mv_length_vertical",
        ] {
            bits.number_to(16, name)?;
        }
        let reordered = bits.number("max_num_reorder_frames")?;
        let held = bits.small(16, "max_dec_frame_buffering")?;
        let reordered = u8::try_from(reordered).ok().filter(|&count| count <= held);
        Ok(Self {
            reordered: reordered.ok_or(Error::Value("max_num_reorder_frames"))?,
            held: held.max(references),
        })
    }
}

/// Table E-1.
fn read_aspect(bits: &mut Bits<'_>) -> Result<Option<(u16, u16)>, Error> {
    let aspect = match bits.byte(8)? {
        1 => (1, 1),
        2 => (12, 11),
        3 => (10, 11),
        4 => (16, 11),
        5 => (40, 33),
        6 => (24, 11),
        7 => (20, 11),
        8 => (32, 11),
        9 => (80, 33),
        10 => (18, 11),
        11 => (15, 11),
        12 => (64, 33),
        13 => (160, 99),
        14 => (4, 3),
        15 => (3, 2),
        16 => (2, 1),
        255 => (bits.short()?, bits.short()?),
        // 0 is "unspecified", and the others are "reserved".
        _ => (0, 0),
    };
    // If either is 0, that means the same.
    Ok((aspect.0 > 0 && aspect.1 > 0).then_some(aspect))
}

fn read_color(bits: &mut Bits<'_>) -> Result<Color, Error> {
    let mut color = Color::UNKNOWN;
    // Without a word about it, the range is limited.
    color.range = Range::Limited;
    if bits.flag()? {
        // video_format: PAL, NTSC and so on.
        bits.take(3)?;
        if bits.flag()? {
            color.range = Range::Full;
        }
        if bits.flag()? {
            color.primaries = bits.byte(8)?;
            color.transfer = bits.byte(8)?;
            color.matrix = bits.byte(8)?;
        }
    }
    Ok(color)
}

fn read_siting(bits: &mut Bits<'_>) -> Result<Siting, Error> {
    const NAME: &str = "chroma_sample_loc_type";
    Ok(match bits.number(NAME)? {
        0 => Siting::Left,
        1 => Siting::Center,
        2 => Siting::TopLeft,
        3 => Siting::Top,
        4 => Siting::BottomLeft,
        5 => Siting::Bottom,
        _ => return Err(Error::Value(NAME)),
    })
}

/// Goes past what is there for a test of how fast bytes may arrive (`hrd_parameters`, section E.1.2).
fn skip_rate(bits: &mut Bits<'_>) -> Result<(), Error> {
    let count = 1 + bits.small(31, "cpb_cnt_minus1")?;
    // bit_rate_scale and cpb_size_scale
    bits.take(8)?;
    for _ in 0..count {
        bits.number("bit_rate_value_minus1")?;
        bits.number("cpb_size_value_minus1")?;
        // cbr_flag
        bits.flag()?;
    }
    // How long four kinds of number are in supplemental information.
    bits.take(20)?;
    Ok(())
}
