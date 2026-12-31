//! Picture parameter set (PPS), sections 7.3.2.3 and 7.4.3.3.

use alloc::boxed::Box;
use alloc::vec::Vec;

use media_picture::Layout;

use crate::bits::Bits;
use crate::{Error, Grid, Kind, ScalingLists, SequenceSet, Tiles, Unit};

/// Parameters shared by slices of a picture. The sequence parameter
/// set can arrive later. Call [`Self::grid`] to check the pair together.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent picture coding tools"
)]
pub struct PictureSet {
    /// Number used in slice headers, from 0 to 63.
    pub id: u8,

    /// Temporal sublayer of the unit. A slice at a lower temporal ID
    /// cannot select this parameter set.
    pub temporal: u8,

    /// Number of the sequence parameter set.
    pub sequence_id: u8,

    /// Whether segments can depend on an earlier slice header.
    pub dependent_segments: bool,

    /// Whether each slice header has a picture output flag.
    pub output_flag_present: bool,

    /// Number of reserved bits before the slice type.
    pub extra_header_bits: u8,

    /// Whether a coefficient sign can be hidden in the level sum.
    pub sign_hiding: bool,

    /// Whether a slice can switch the CABAC initialization table.
    pub cabac_init_present: bool,

    /// Default numbers of active references for lists 0 and 1.
    pub active: [u8; 2],

    /// Initial luma quantization parameter before slice deltas.
    pub initial_qp: i8,

    /// Whether intra prediction can only use other intra blocks.
    pub constrained_intra: bool,

    /// Whether transform skip is enabled.
    pub transform_skip: bool,

    /// Maximum coding tree depth for local QP changes, if enabled.
    pub qp_delta_depth: Option<u8>,

    /// Offsets for Cb and Cr quantization parameters.
    pub chroma_qp: [i8; 2],

    /// Whether a slice supplies additional chroma offsets.
    pub slice_chroma_qp: bool,

    /// Whether a P slice uses explicit prediction weights.
    pub weighted_pred: bool,

    /// Whether a B slice uses explicit prediction weights.
    pub weighted_bipred: bool,

    /// Whether a coding unit can bypass transform and quantization.
    pub transquant_bypass: bool,

    /// Tiling of the coded picture, when enabled.
    pub tiles: Option<Tiles>,

    /// Whether to synchronize entropy contexts at row boundaries.
    pub entropy_sync: bool,

    /// Whether in-loop filters can cross tile boundaries.
    pub filter_across_tiles: bool,

    /// Whether in-loop filters can cross slice boundaries.
    pub filter_across_slices: bool,

    /// Deblocking controls if present. When absent, deblocking is
    /// enabled with zero offsets and a slice cannot override it.
    pub deblocking: Option<Deblocking>,

    /// Explicit scaling lists that override the sequence lists.
    pub scaling: Option<Box<ScalingLists>>,

    /// Whether a slice can modify the reference lists.
    pub lists_modification: bool,

    /// Base-two logarithm of the parallel motion merge region size.
    pub log2_parallel_merge: u8,

    /// Whether each slice segment header has a length-prefixed extension.
    pub header_extension: bool,

    /// Picture range extension tools when present.
    pub range: Option<PictureRange>,

    /// Flags of opaque multilayer, 3D, screen content and future extensions,
    /// in bits 6, 5, 4 and 3 through 0 respectively.
    pub other_extensions: u8,
}

/// Defaults for the deblocking filter when the PPS supplies controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Deblocking {
    /// Whether the slice header can override this setting.
    pub can_override: bool,

    /// Stored beta and tC offsets (both divided by two).
    /// Absent when filtering is disabled by default.
    pub offsets_div2: Option<[i8; 2]>,
}

/// Picture range extension coding tools (7.3.2.3.2).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PictureRange {
    /// Base-two logarithm of the largest skipped transform side.
    pub log2_max_transform_skip: u8,

    /// Whether luma residuals can predict chroma residuals.
    pub cross_component_prediction: bool,

    /// Maximum coding tree depth for local chroma QP offsets, when enabled.
    pub chroma_qp_depth: Option<u8>,

    /// Selectable pairs of Cb and Cr offsets. Empty when disabled.
    pub chroma_qp_list: Vec<[i8; 2]>,

    /// Left shifts for luma and chroma sample adaptive offsets.
    pub sao_shift: [u8; 2],
}

impl PictureSet {
    /// Reads a base-layer picture parameter set independently of its SPS.
    /// Interprets the range extension and reports the other extension flags
    /// without interpreting or validating their payloads. Supports up to
    /// 40 columns and 44 rows of tiles (table A.8 through level 7.2).
    ///
    /// # Errors
    ///
    /// If the unit has another kind, belongs to an enhancement layer,
    /// exceeds 32 MiB, has missing or invalid fields, or exceeds the tile limits.
    pub fn new(unit: &Unit<'_>) -> Result<Self, Error> {
        let payload = unit.parameter(Kind::PictureSet)?;
        let bits = &mut Bits::new(&payload)?;
        let id = bits.small(63, "pps_pic_parameter_set_id")?;
        let sequence_id = bits.small(15, "pps_seq_parameter_set_id")?;
        let dependent_segments = bits.flag()?;
        let output_flag_present = bits.flag()?;

        // Values above two are reserved, but decoders must accept them.
        let extra_header_bits = bits.byte(3)?;
        let sign_hiding = bits.flag()?;
        let cabac_init_present = bits.flag()?;
        let active = [
            bits.small(14, "num_ref_idx_l0_default_active_minus1")? + 1,
            bits.small(14, "num_ref_idx_l1_default_active_minus1")? + 1,
        ];
        let initial_qp = bits.signed(-74, 25, "init_qp_minus26")? + 26;
        let constrained_intra = bits.flag()?;
        let transform_skip = bits.flag()?;
        let qp_delta_depth = bits
            .flag()?
            .then(|| bits.small(3, "diff_cu_qp_delta_depth"))
            .transpose()?;
        let chroma_qp = [
            bits.signed(-12, 12, "pps_cb_qp_offset")?,
            bits.signed(-12, 12, "pps_cr_qp_offset")?,
        ];
        let slice_chroma_qp = bits.flag()?;
        let weighted_pred = bits.flag()?;
        let weighted_bipred = bits.flag()?;
        let transquant_bypass = bits.flag()?;
        let tiles_enabled = bits.flag()?;
        let entropy_sync = bits.flag()?;
        let tiles = tiles_enabled.then(|| Tiles::read(bits)).transpose()?;
        let filter_across_tiles = !tiles_enabled || bits.flag()?;
        let filter_across_slices = bits.flag()?;
        let deblocking = bits.flag()?.then(|| Deblocking::read(bits)).transpose()?;
        let scaling = if bits.flag()? {
            Some(Box::new(ScalingLists::read(bits)?))
        } else {
            None
        };
        let lists_modification = bits.flag()?;
        let log2_parallel_merge = 2 + bits.small(4, "log2_parallel_merge_level_minus2")?;
        let header_extension = bits.flag()?;
        let flags = if bits.flag()? { bits.byte(8)? } else { 0 };
        let range = (flags & 0x80 != 0)
            .then(|| PictureRange::read(bits, transform_skip))
            .transpose()?;
        let other_extensions = flags & 0x7f;
        if other_extensions == 0 {
            bits.finish()?;
        }
        Ok(Self {
            id,
            temporal: unit.temporal,
            sequence_id,
            dependent_segments,
            output_flag_present,
            extra_header_bits,
            sign_hiding,
            cabac_init_present,
            active,
            initial_qp,
            constrained_intra,
            transform_skip,
            qp_delta_depth,
            chroma_qp,
            slice_chroma_qp,
            weighted_pred,
            weighted_bipred,
            transquant_bypass,
            tiles,
            entropy_sync,
            filter_across_tiles,
            filter_across_slices,
            deblocking,
            scaling,
            lists_modification,
            log2_parallel_merge,
            header_extension,
            range,
            other_extensions,
        })
    }

    /// Checks this picture set against its sequence and derives CTB and tile
    /// boundaries from the coded dimensions, including padded edge blocks.
    /// Checks syntax and geometry. Profile-specific tile sizes and VUI
    /// segmentation restrictions are outside this check.
    ///
    /// # Errors
    ///
    /// If the IDs, coding tools, bit depths, block sizes or tile dimensions
    /// conflict, the grid exceeds 40 columns or 44 rows, or the picture
    /// needs more than `u32::MAX` CTBs.
    pub fn grid(&self, sequence: &SequenceSet) -> Result<Grid, Error> {
        if sequence.id != self.sequence_id {
            return Err(Error::Value("pps_seq_parameter_set_id"));
        }
        let blocks = sequence.blocks;
        let depth = blocks
            .ctb
            .checked_sub(blocks.min_cb)
            .ok_or(Error::Value("CtbLog2SizeY"))?;
        if i16::from(self.initial_qp) < -6 * (i16::from(sequence.luma_bits) - 8) {
            return Err(Error::Value("init_qp_minus26"));
        }
        if self.qp_delta_depth.is_some_and(|d| d > depth) {
            return Err(Error::Value("diff_cu_qp_delta_depth"));
        }
        if self.log2_parallel_merge > blocks.ctb {
            return Err(Error::Value("log2_parallel_merge_level_minus2"));
        }
        if self.scaling.is_some() && !sequence.scaling_enabled {
            return Err(Error::Value("pps_scaling_list_data_present_flag"));
        }
        let chroma = sequence.layout != Layout::Gray && !sequence.has_separate_planes;
        if !chroma && self.slice_chroma_qp {
            return Err(Error::Value("pps_slice_chroma_qp_offsets_present_flag"));
        }
        if let Some(range) = &self.range {
            range.check(sequence, chroma, depth)?;
        }
        Grid::new(sequence, self.tiles.as_ref())
    }
}

impl Deblocking {
    fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        Ok(Self {
            can_override: bits.flag()?,
            offsets_div2: if bits.flag()? {
                None
            } else {
                Some([
                    bits.signed(-6, 6, "pps_beta_offset_div2")?,
                    bits.signed(-6, 6, "pps_tc_offset_div2")?,
                ])
            },
        })
    }
}

impl PictureRange {
    fn read(bits: &mut Bits<'_>, skip: bool) -> Result<Self, Error> {
        let log2_max_transform_skip = if skip {
            2 + bits.small(3, "log2_max_transform_skip_block_size_minus2")?
        } else {
            2
        };
        let cross_component_prediction = bits.flag()?;
        let mut chroma_qp_list = Vec::new();
        let chroma_qp_depth = if bits.flag()? {
            let depth = bits.small(3, "diff_cu_chroma_qp_offset_depth")?;
            let count = bits.small(5, "chroma_qp_offset_list_len_minus1")? + 1;
            for _ in 0..count {
                chroma_qp_list.push([
                    bits.signed(-12, 12, "cb_qp_offset_list")?,
                    bits.signed(-12, 12, "cr_qp_offset_list")?,
                ]);
            }
            Some(depth)
        } else {
            None
        };
        Ok(Self {
            log2_max_transform_skip,
            cross_component_prediction,
            chroma_qp_depth,
            chroma_qp_list,
            sao_shift: [
                bits.small(6, "log2_sao_offset_scale_luma")?,
                bits.small(6, "log2_sao_offset_scale_chroma")?,
            ],
        })
    }

    fn check(&self, sequence: &SequenceSet, chroma: bool, depth: u8) -> Result<(), Error> {
        if self.log2_max_transform_skip > sequence.blocks.max_tb {
            return Err(Error::Value("log2_max_transform_skip_block_size_minus2"));
        }
        if self.cross_component_prediction && (!chroma || sequence.layout != Layout::Yuv444) {
            return Err(Error::Value("cross_component_prediction_enabled_flag"));
        }
        if self.chroma_qp_depth.is_some_and(|d| !chroma || d > depth) {
            return Err(Error::Value("chroma_qp_offset_list"));
        }
        if self.sao_shift[0] > sequence.luma_bits.saturating_sub(10)
            || self.sao_shift[1] > sequence.chroma_bits.saturating_sub(10)
        {
            return Err(Error::Value("log2_sao_offset_scale"));
        }
        Ok(())
    }
}
