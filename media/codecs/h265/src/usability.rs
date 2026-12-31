//! Optional presentation and timing information (Annex E).

use media_picture::{Color, Edges, Layout, Range, Siting};

use crate::bits::Bits;
use crate::timing::Hrd;
use crate::{Error, Timing};

/// Video usability information. The conformance window already applies
/// before the additional display offsets in this structure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Usability {
    /// Width and height of one sample, when the ratio is known.
    pub aspect_ratio: Option<(u16, u16)>,

    /// Whether cropping for overscan is appropriate, when specified.
    pub overscan: Option<bool>,

    /// Source video format number, if the video signal type is present.
    pub video_format: Option<u8>,

    /// H.273 identifiers and the sample range. The range defaults to limited.
    pub color: Color,

    /// Chroma locations for the top and bottom fields when signalled.
    /// They apply to 4:2:0 only.
    pub locations: Option<[Siting; 2]>,

    /// Whether all chroma samples are indicated to be neutral.
    pub neutral_chroma: bool,

    /// Whether the pictures represent fields.
    pub field_sequence: bool,

    /// Whether picture timing messages carry field and frame information.
    pub frame_field_info: bool,

    /// Additional margins inside the conformance window, in luma samples.
    pub display: Option<Edges>,

    /// Sequence clock when present.
    pub timing: Option<Timing>,

    /// Restrictions for decoders when present.
    pub restrictions: Option<Restrictions>,
}

/// Stream limits from the video usability information.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Restrictions {
    /// Whether the tile structure stays fixed.
    pub fixed_tiles: bool,

    /// Whether motion vectors may address samples beyond picture edges.
    pub motion_over_boundaries: bool,

    /// Whether reference picture lists are restricted.
    pub restricted_lists: bool,

    /// Lower bound on spatial segmentation (`min_spatial_segmentation_idc`).
    pub min_spatial_segmentation: u16,

    /// Divisor in the picture byte limit. Zero specifies no limit.
    pub max_bytes_per_pic_denom: u8,

    /// Divisor in the coding unit bit limit. Zero specifies no limit.
    pub max_bits_per_min_cu_denom: u8,

    /// Base-two logarithms of the horizontal and vertical motion limits.
    pub log2_max_mv_length: [u8; 2],
}

impl Usability {
    pub(crate) fn read(
        bits: &mut Bits<'_>,
        layout: Layout,
        visible: (u32, u32),
        sublayers: u8,
        source_flags: u8,
    ) -> Result<Self, Error> {
        let aspect_ratio = Self::aspect_ratio(bits)?;
        let overscan = bits.flag()?.then(|| bits.flag()).transpose()?;
        let mut color = Color {
            range: Range::Limited,
            ..Color::UNKNOWN
        };
        let video_format = if bits.flag()? {
            let format = bits.byte(3)?;
            if bits.flag()? {
                color.range = Range::Full;
            }
            if bits.flag()? {
                color.primaries = bits.byte(8)?;
                color.transfer = bits.byte(8)?;
                color.matrix = bits.byte(8)?;
            }
            Some(format)
        } else {
            None
        };
        let locations = bits
            .flag()?
            .then(|| Ok([Self::location(bits)?, Self::location(bits)?]))
            .transpose()?;
        let neutral_chroma = bits.flag()?;
        let field_sequence = bits.flag()?;
        let frame_field_info = bits.flag()?;

        // The first constraint byte starts with progressive source,
        // interlaced source, non-packed and frame-only (E.3.1).
        if field_sequence && source_flags & 0x10 != 0 {
            return Err(Error::Value("field_seq_flag"));
        }
        if !frame_field_info && (field_sequence || source_flags & 0xc0 == 0xc0) {
            return Err(Error::Value("frame_field_info_present_flag"));
        }
        let display = window(bits, layout)?;
        if let Some(edges) = display {
            cropped(visible, edges).ok_or(Error::Value("default_display_window"))?;
        }
        let timing = if bits.flag()? {
            let clock = Timing::read(bits)?;
            if bits.flag()? {
                Hrd::default().read(bits, true, sublayers)?;
            }
            Some(clock)
        } else {
            None
        };
        Ok(Self {
            aspect_ratio,
            overscan,
            video_format,
            color,
            locations,
            neutral_chroma,
            field_sequence,
            frame_field_info,
            display,
            timing,
            restrictions: bits.flag()?.then(|| Restrictions::read(bits)).transpose()?,
        })
    }

    /// Table E.1. Reserved codes and zero dimensions leave the ratio unknown.
    fn aspect_ratio(bits: &mut Bits<'_>) -> Result<Option<(u16, u16)>, Error> {
        const RATIOS: [(u16, u16); 16] = [
            (1, 1),
            (12, 11),
            (10, 11),
            (16, 11),
            (40, 33),
            (24, 11),
            (20, 11),
            (32, 11),
            (80, 33),
            (18, 11),
            (15, 11),
            (64, 33),
            (160, 99),
            (4, 3),
            (3, 2),
            (2, 1),
        ];
        if !bits.flag()? {
            return Ok(None);
        }
        let id = bits.byte(8)?;
        Ok(match id {
            1..=16 => Some(RATIOS[usize::from(id - 1)]),
            255 => {
                let width = bits.word(16)?;
                let height = bits.word(16)?;
                (width != 0 && height != 0).then_some((width, height))
            }
            _ => None,
        })
    }

    fn location(bits: &mut Bits<'_>) -> Result<Siting, Error> {
        Ok(match bits.ue()? {
            0 => Siting::Left,
            1 => Siting::Center,
            2 => Siting::TopLeft,
            3 => Siting::Top,
            4 => Siting::BottomLeft,
            5 => Siting::Bottom,
            _ => return Err(Error::Value("chroma_sample_loc_type")),
        })
    }
}

impl Restrictions {
    fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        Ok(Self {
            fixed_tiles: bits.flag()?,
            motion_over_boundaries: bits.flag()?,
            restricted_lists: bits.flag()?,
            min_spatial_segmentation: u16::try_from(
                bits.limited(4095, "min_spatial_segmentation_idc")?,
            )
            .map_err(|_| Error::Value("min_spatial_segmentation_idc"))?,
            max_bytes_per_pic_denom: bits.small(16, "max_bytes_per_pic_denom")?,
            max_bits_per_min_cu_denom: bits.small(16, "max_bits_per_min_cu_denom")?,
            log2_max_mv_length: [
                bits.small(15, "log2_max_mv_length_horizontal")?,
                bits.small(15, "log2_max_mv_length_vertical")?,
            ],
        })
    }
}

/// The two windows use the same units even when chroma is coded separately.
pub(crate) fn window(bits: &mut Bits<'_>, layout: Layout) -> Result<Option<Edges>, Error> {
    if !bits.flag()? {
        return Ok(None);
    }
    let (x, y) = layout.step(1);
    let mut margin = |scale| {
        bits.ue()?
            .checked_mul(scale)
            .ok_or(Error::Value("window offset"))
    };
    Ok(Some(Edges {
        left: margin(x)?,
        right: margin(x)?,
        top: margin(y)?,
        bottom: margin(y)?,
    }))
}

/// A window must include at least one luma sample in both directions.
pub(crate) fn cropped((w, h): (u32, u32), edges: Edges) -> Option<(u32, u32)> {
    let width = w.checked_sub(edges.left)?.checked_sub(edges.right)?;
    let height = h.checked_sub(edges.top)?.checked_sub(edges.bottom)?;
    (width > 0 && height > 0).then_some((width, height))
}
