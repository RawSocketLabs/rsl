//! Sequence parameter set (SPS), sections 7.3.2.2 and 7.4.3.2.

use alloc::boxed::Box;
use alloc::vec::Vec;

use media_picture::{Edges, Format, Layout, Range, Siting};

use crate::bits::Bits;
use crate::usability::{cropped, window};
use crate::{
    Blocks, Error, Kind, LongTerm, Ordering, Pcm, ProfileTierLevel, ScalingLists, ShortTerm, Unit,
    Usability,
};

/// Format, coding tools and reference picture sets for a sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent flags in the sequence parameter set"
)]
pub struct SequenceSet {
    /// Number used by picture parameter sets, from 0 to 15.
    pub id: u8,

    /// Number of the video parameter set.
    pub video_id: u8,

    /// Whether lower temporal sublayers can always switch up.
    pub temporal_nesting: bool,

    /// General profile, tier and level.
    pub profile: ProfileTierLevel,

    /// Limits for each temporal sublayer, starting at zero.
    pub ordering: Vec<Ordering>,

    /// Coded width in luma samples, before applying the conformance window.
    pub width: u32,

    /// Coded height in luma samples, before applying the conformance window.
    pub height: u32,

    /// Samples outside the conformance window, in luma units.
    pub hidden: Edges,

    /// Plane layout, including the subsampling of chroma.
    pub layout: Layout,

    /// Whether the three full-resolution planes are coded independently.
    pub has_separate_planes: bool,

    /// Bits per luma sample.
    pub luma_bits: u8,

    /// Signalled bits per chroma sample. Ignored for separate planes or monochrome.
    pub chroma_bits: u8,

    /// Number of low picture order count bits stored in slice headers.
    pub poc_bits: u8,

    /// Coding and transform block sizes.
    pub blocks: Blocks,

    /// Whether to apply scaling lists. With this flag clear every scale is 16.
    pub scaling_enabled: bool,

    /// Lists supplied here. When scaling is enabled and neither parameter
    /// set supplies lists, use [the default lists](ScalingLists::default).
    pub scaling: Option<Box<ScalingLists>>,

    /// Whether asymmetric motion partitions are enabled.
    pub amp_enabled: bool,

    /// Whether sample adaptive offset filtering is enabled.
    pub sao_enabled: bool,

    /// Uncompressed sample coding parameters, when enabled.
    pub pcm: Option<Pcm>,

    /// Short-term reference sets after prediction. Negative deltas come
    /// first, then positive, each group nearest to farthest. Intermediate
    /// predictions can contain more entries than a slice can select.
    pub short_term: Vec<Vec<ShortTerm>>,

    /// Long-term candidates. An empty list still allows long-term
    /// references declared in slice headers. `None` disables them.
    pub long_term: Option<Vec<LongTerm>>,

    /// Whether temporal motion vector prediction is enabled.
    pub temporal_mvp: bool,

    /// Whether to allow strong smoothing for intra prediction.
    pub strong_intra_smoothing: bool,

    /// Video usability information, if present.
    pub usability: Option<Usability>,

    /// Range extension coding tools, if signalled.
    pub range: Option<RangeExtension>,

    /// Uninterpreted extension flags. Bits 6, 5 and 4 signal multilayer,
    /// 3D and screen content coding respectively. Bits 0 to 3 are reserved.
    pub other_extensions: u8,
}

/// Coding tools of the sequence range extension (7.3.2.2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one flag per range extension tool"
)]
pub struct RangeExtension {
    /// Rotate residuals in skipped 4×4 intra transforms.
    pub transform_skip_rotation: bool,

    /// Use separate contexts for skipped transforms.
    pub transform_skip_context: bool,

    /// Implicit differential coding of residuals for intra prediction.
    pub implicit_rdpcm: bool,

    /// Explicit differential coding of residuals for inter prediction.
    pub explicit_rdpcm: bool,

    /// Increase the dynamic range of transform coefficients.
    pub extended_precision: bool,

    /// Disable filtering of intra reference samples.
    pub intra_smoothing_disabled: bool,

    /// Increase precision of weighted prediction offsets.
    pub high_precision_offsets: bool,

    /// Adapt Rice parameters across transform blocks.
    pub persistent_rice_adaptation: bool,

    /// Align bypass-coded bins in residual coding.
    pub cabac_bypass_alignment: bool,
}

impl SequenceSet {
    /// Reads a base-layer sequence parameter set independently of the VPS.
    /// Parses the range extension and reports other extension flags without
    /// interpreting or validating their payloads. Sublayer profiles and
    /// HRD schedules are consumed without retaining them.
    ///
    /// # Errors
    ///
    /// If the unit is of another kind, belongs to an enhancement layer,
    /// exceeds 32 MiB, or contains missing or invalid fields.
    pub fn new(unit: &Unit<'_>) -> Result<Self, Error> {
        let payload = unit.parameter(Kind::SequenceSet)?;
        let bits = &mut Bits::new(&payload)?;
        let video_id = bits.byte(4)?;
        let (sublayers, temporal_nesting) = Ordering::sublayers(bits)?;
        let profile = ProfileTierLevel::in_set(bits, sublayers)?;
        let id = bits.small(15, "sps_seq_parameter_set_id")?;
        let layout = match bits.ue()? {
            0 => Layout::Gray,
            1 => Layout::Yuv420,
            2 => Layout::Yuv422,
            3 => Layout::Yuv444,
            _ => return Err(Error::Value("chroma_format_idc")),
        };
        let has_separate_planes = layout == Layout::Yuv444 && bits.flag()?;
        let width = bits.ue()?;
        let height = bits.ue()?;
        let hidden = window(bits, layout)?.unwrap_or_default();
        let visible = cropped((width, height), hidden).ok_or(Error::Value("conformance_window"))?;
        let luma_bits = 8 + bits.small(8, "bit_depth_luma_minus8")?;
        let chroma_bits = 8 + bits.small(8, "bit_depth_chroma_minus8")?;
        let poc_bits = 4 + bits.small(12, "log2_max_pic_order_cnt_lsb_minus4")?;
        let ordering = Ordering::read(bits, sublayers)?;
        let blocks = Blocks::read(bits)?;
        let side = 1 << blocks.min_cb;
        if !width.is_multiple_of(side) || !height.is_multiple_of(side) {
            return Err(Error::Value("picture size in minimum coding blocks"));
        }
        let scaling_enabled = bits.flag()?;
        let scaling = if scaling_enabled && bits.flag()? {
            Some(Box::new(ScalingLists::read(bits)?))
        } else {
            None
        };
        let amp_enabled = bits.flag()?;
        let sao_enabled = bits.flag()?;
        let chroma = (layout != Layout::Gray && !has_separate_planes).then_some(chroma_bits);
        let pcm = blocks.pcm(bits, luma_bits, chroma)?;

        // The current picture itself occupies one buffer.
        let limit = ordering[usize::from(sublayers - 1)].buffering - 1;
        let count = bits.small(64, "num_short_term_ref_pic_sets")?;
        let mut short_term = Vec::with_capacity(usize::from(count));
        for _ in 0..count {
            short_term.push(ShortTerm::read(bits, &short_term, limit, false)?.0);
        }
        let long_term = Self::long_term(bits, poc_bits)?;
        let temporal_mvp = bits.flag()?;
        let strong_intra_smoothing = bits.flag()?;
        let usability = bits
            .flag()?
            .then(|| Usability::read(bits, layout, visible, sublayers, profile.constraints[0]))
            .transpose()?;
        let flags = if bits.flag()? { bits.byte(8)? } else { 0 };
        let range = (flags & 0x80 != 0)
            .then(|| RangeExtension::read(bits))
            .transpose()?;
        let other_extensions = flags & 0x7f;
        if other_extensions == 0 {
            bits.finish()?;
        }
        Ok(Self {
            id,
            video_id,
            temporal_nesting,
            profile,
            ordering,
            width,
            height,
            hidden,
            layout,
            has_separate_planes,
            luma_bits,
            chroma_bits,
            poc_bits,
            blocks,
            scaling_enabled,
            scaling,
            amp_enabled,
            sao_enabled,
            pcm,
            short_term,
            long_term,
            temporal_mvp,
            strong_intra_smoothing,
            usability,
            range,
            other_extensions,
        })
    }

    fn long_term(bits: &mut Bits<'_>, poc_bits: u8) -> Result<Option<Vec<LongTerm>>, Error> {
        if !bits.flag()? {
            return Ok(None);
        }
        let count = bits.small(32, "num_long_term_ref_pics_sps")?;
        let mut entries = Vec::with_capacity(usize::from(count));
        for _ in 0..count {
            entries.push(LongTerm {
                poc_lsb: bits.word(u32::from(poc_bits))?,
                used: bits.flag()?,
            });
        }
        Ok(Some(entries))
    }

    /// Output format after applying the conformance window. Does not apply
    /// the optional display window. Uses the top field location for 4:2:0.
    /// Returns `None` if edited dimensions or margins leave no visible sample.
    #[must_use]
    pub fn format(&self) -> Option<Format> {
        let (width, height) = cropped((self.width, self.height), self.hidden)?;
        let mut format = Format::new(width, height, self.layout, self.luma_bits);
        if !self.has_separate_planes {
            format.chroma_bits = self.chroma_bits;
        }
        format.siting = match self.layout {
            Layout::Yuv420 => self
                .usability
                .and_then(|v| v.locations)
                .map_or(Siting::Left, |pair| pair[0]),
            Layout::Yuv422 => Siting::TopLeft,
            _ => Siting::Unspecified,
        };
        format.color.range = Range::Limited;
        if let Some(vui) = self.usability {
            format.color = vui.color;
        }
        Some(format)
    }
}

impl RangeExtension {
    fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        Ok(Self {
            transform_skip_rotation: bits.flag()?,
            transform_skip_context: bits.flag()?,
            implicit_rdpcm: bits.flag()?,
            explicit_rdpcm: bits.flag()?,
            extended_precision: bits.flag()?,
            intra_smoothing_disabled: bits.flag()?,
            high_precision_offsets: bits.flag()?,
            persistent_rice_adaptation: bits.flag()?,
            cabac_bypass_alignment: bits.flag()?,
        })
    }
}
