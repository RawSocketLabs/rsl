//! Fields supplied by an independent slice segment (7.3.6 and 7.4.7).

use alloc::vec::Vec;

use media_picture::Layout;

use crate::bits::Bits;
use crate::{Error, PictureSet, References, Resolved, Weights};

/// Prediction available to a slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SliceKind {
    /// Intra prediction only.
    I,

    /// Inter prediction with one reference list.
    P,

    /// Inter prediction with two reference lists.
    B,
}

/// Header fields shared with subsequent dependent segments of this slice.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent slice header flags"
)]
pub struct Slice {
    /// Permitted prediction modes.
    pub kind: SliceKind,

    /// Whether to output this picture.
    pub output: bool,

    /// Plane index when the planes are coded separately.
    pub plane: Option<u8>,

    /// Low bits of the picture order count. Zero for an IDR picture.
    pub poc_lsb: u16,

    /// References to use or retain, including those selected from the SPS.
    pub references: References,

    /// Whether temporal motion vector prediction is enabled in this slice.
    pub temporal_mvp: bool,

    /// Sample adaptive offset filtering for luma and chroma.
    pub sao: [bool; 2],

    /// Inter prediction parameters of P and B slices.
    pub prediction: Option<Prediction>,

    /// Initial luma quantization parameter including the slice delta.
    pub qp: i8,

    /// Combined picture and slice offsets for Cb and Cr.
    pub chroma_qp: [i8; 2],

    /// Whether coding units can select local chroma offsets.
    pub local_chroma_qp: bool,

    /// Effective beta and tC offsets divided by two. Absent if disabled.
    pub deblocking_div2: Option<[i8; 2]>,

    /// Whether in-loop filters may cross slice boundaries.
    pub filter_across_slices: bool,
}

/// Inter prediction settings of a P or B slice.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Prediction {
    /// Active reference counts. List 1 is empty for P slices.
    pub active: [u8; 2],

    /// Indices into each temporary reference list. Empty for default order.
    pub modification: [Vec<u8>; 2],

    /// Whether to infer zero motion vector differences for list 1
    /// in bidirectional prediction.
    pub zero_mvd_l1: bool,

    /// Whether to initialize CABAC with the other inter slice type.
    pub swap_init: bool,

    /// Reference list and index for temporal motion vector prediction.
    pub collocated: Option<(u8, u8)>,

    /// Explicit weighted prediction table, if enabled.
    pub weights: Option<Weights>,

    /// Maximum number of motion merge candidates, from one to five.
    pub max_merge: u8,
}

impl Slice {
    pub(crate) fn read(
        bits: &mut Bits<'_>,
        sets: &Resolved<'_>,
        number: u8,
        temporal: u8,
    ) -> Result<Self, Error> {
        let picture = sets.picture;
        let seq = sets.sequence;
        let limit = seq.ordering[usize::from(temporal)].buffering - 1;
        bits.skip(u32::from(picture.extra_header_bits))?;
        let kind = match bits.ue()? {
            0 => SliceKind::B,
            1 => SliceKind::P,
            2 => SliceKind::I,
            _ => return Err(Error::Value("slice_type")),
        };
        if kind != SliceKind::I && (number >= 16 || limit == 0) {
            return Err(Error::Value("slice_type"));
        }
        let output = !picture.output_flag_present || bits.flag()?;
        let plane = if seq.has_separate_planes {
            Some(bits.index(3, "colour_plane_id")?.to_le_bytes()[0])
        } else {
            None
        };
        let (poc_lsb, references, temporal_mvp) = if matches!(number, 19 | 20) {
            (0, References::default(), false)
        } else {
            let poc = bits.word(u32::from(seq.poc_bits))?;
            let refs = References::read(bits, seq, limit, poc)?;
            (poc, refs, seq.temporal_mvp && bits.flag()?)
        };
        let used = references.used();
        if (number >= 16 && used != 0) || (kind != SliceKind::I && used == 0) {
            return Err(Error::Value("NumPicTotalCurr"));
        }
        let chroma = seq.layout != Layout::Gray && !seq.has_separate_planes;
        let sao = [
            seq.sao_enabled && bits.flag()?,
            seq.sao_enabled && chroma && bits.flag()?,
        ];
        let prediction = if kind == SliceKind::I {
            None
        } else {
            Some(Prediction::read(
                bits,
                sets,
                kind,
                temporal_mvp,
                used,
                chroma,
            )?)
        };
        let qp = picture
            .initial_qp
            .checked_add(bits.signed(-99, 99, "slice_qp_delta")?)
            .filter(|&q| (-6 * (i16::from(seq.luma_bits) - 8)..=51).contains(&i16::from(q)))
            .ok_or(Error::Value("SliceQpY"))?;
        let mut chroma_qp = picture.chroma_qp;
        if picture.slice_chroma_qp {
            for offset in &mut chroma_qp {
                *offset += bits.signed(-12, 12, "slice_chroma_qp_offset")?;
                if !(-12..=12).contains(offset) {
                    return Err(Error::Value("combined chroma QP offset"));
                }
            }
        }
        let local_chroma_qp = picture
            .range
            .as_ref()
            .is_some_and(|r| r.chroma_qp_depth.is_some())
            && bits.flag()?;
        let deblocking_div2 = Self::deblocking(bits, picture)?;
        let filter_across_slices = picture.filter_across_slices
            && ((!sao[0] && !sao[1] && deblocking_div2.is_none()) || bits.flag()?);
        Ok(Self {
            kind,
            output,
            plane,
            poc_lsb,
            references,
            temporal_mvp,
            sao,
            prediction,
            qp,
            chroma_qp,
            local_chroma_qp,
            deblocking_div2,
            filter_across_slices,
        })
    }

    fn deblocking(bits: &mut Bits<'_>, picture: &PictureSet) -> Result<Option<[i8; 2]>, Error> {
        let Some(control) = picture.deblocking else {
            return Ok(Some([0, 0]));
        };
        if !control.can_override || !bits.flag()? {
            return Ok(control.offsets_div2);
        }
        if bits.flag()? {
            return Ok(None);
        }
        Ok(Some([
            bits.signed(-6, 6, "slice_beta_offset_div2")?,
            bits.signed(-6, 6, "slice_tc_offset_div2")?,
        ]))
    }
}

impl Prediction {
    fn read(
        bits: &mut Bits<'_>,
        sets: &Resolved<'_>,
        kind: SliceKind,
        temporal_mvp: bool,
        used: usize,
        chroma: bool,
    ) -> Result<Self, Error> {
        let picture = sets.picture;
        let bi = kind == SliceKind::B;
        let mut active = picture.active;
        if !bi {
            active[1] = 0;
        }
        if bits.flag()? {
            active[0] = bits.small(14, "num_ref_idx_l0_active_minus1")? + 1;
            if bi {
                active[1] = bits.small(14, "num_ref_idx_l1_active_minus1")? + 1;
            }
        }
        let mut modification = [Vec::new(), Vec::new()];
        if picture.lists_modification && used > 1 {
            for (list, count) in modification.iter_mut().zip(active) {
                if count > 0 && bits.flag()? {
                    for _ in 0..count {
                        list.push(bits.choice(used, "list_entry")?);
                    }
                }
            }
        }
        let zero_mvd_l1 = bi && bits.flag()?;
        let swap_init = picture.cabac_init_present && bits.flag()?;
        let collocated = if temporal_mvp {
            let list = u8::from(bi && !bits.flag()?);
            let max = active[usize::from(list)] - 1;
            let index = if max == 0 {
                0
            } else {
                bits.small(max, "collocated_ref_idx")?
            };
            Some((list, index))
        } else {
            None
        };
        let weighted = if bi {
            picture.weighted_bipred
        } else {
            picture.weighted_pred
        };
        let weights = weighted
            .then(|| Weights::read(bits, sets.sequence, active, chroma))
            .transpose()?;
        let max_merge = 5 - bits.small(4, "five_minus_max_num_merge_cand")?;
        Ok(Self {
            active,
            modification,
            zero_mvd_l1,
            swap_init,
            collocated,
            weights,
            max_merge,
        })
    }
}
