//! What some pictures of a sequence have in common.

use crate::bits::Bits;
use crate::scaling::Fallback;
use crate::{Error, Feature, Scaling, SequenceSet};

/// What some pictures of a sequence have in common (a picture parameter set, section 7.3.2.2).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a flag of the standard"
)]
pub struct PictureSet {
    /// Its number, by which slices name it.
    pub id: u8,

    /// The number of the sequence parameter set that it goes with.
    pub sequence: u8,

    /// How the numbers in slices are stored.
    pub entropy: Entropy,

    /// Whether slices of whole frames say when the bottom field is shown
    /// (`bottom_field_pic_order_in_frame_present_flag`).
    pub has_bottom_order: bool,

    /// How many pictures the slices can refer to with each of their two lists, unless they say otherwise. From 1 to 32.
    pub references: [u8; 2],

    /// Whether P slices say how much each picture that they refer to counts.
    pub is_weighted: bool,

    /// How much each of two pictures counts in B slices.
    pub mix: Mix,

    /// The quantizer that slices start from, from -36 to 51. Larger ones are coarser.
    pub quantizer: i8,

    /// How much is added to it for each of the two planes of color, from -12 to 12.
    pub chroma_offsets: [i8; 2],

    /// Whether slices say how the edges of blocks are smoothed.
    pub has_deblocking: bool,

    /// Whether macroblocks without references never depend on any that have some.
    pub is_intra_constrained: bool,

    /// Whether slices say if they are only for a decoder that has missed others.
    pub has_redundant: bool,

    /// Whether the optional syntax starting with `transform_8x8_mode_flag` was present,
    /// even if every value matches its inferred default.
    pub has_extension: bool,

    /// Whether macroblocks can have blocks of 8x8.
    pub has_eight: bool,

    /// How coarsely each frequency is stored. Lists that are not there are filled in, from the sequence or the standard.
    pub scaling: Scaling,
}

/// How the numbers in slices are stored (`entropy_coding_mode_flag`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Entropy {
    /// Each has its own bits.
    Cavlc,

    /// They share bits, which is smaller and slower.
    Cabac,
}

/// How much each of two pictures counts that a block in a B slice is mixed from (`weighted_bipred_idc`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mix {
    /// 0: both the same.
    Even,

    /// 1: slices say it.
    Stored,

    /// 2: it follows from how far away in time each is.
    ByDistance,
}

impl PictureSet {
    /// The number of a picture parameter set, and that of the sequence it goes with. All the rest depends on that one.
    pub(crate) fn ids(payload: &[u8]) -> Result<(u8, u8), Error> {
        Self::read_ids(&mut Bits::new(payload)?)
    }

    fn read_ids(bits: &mut Bits<'_>) -> Result<(u8, u8), Error> {
        let id = bits.small(255, "pic_parameter_set_id")?;
        let sequence = bits.small(31, "seq_parameter_set_id")?;
        Ok((id, sequence))
    }

    /// Makes sure that all macroblocks are in the same slice group.
    pub(crate) fn check_groups(payload: &[u8]) -> Result<(), Error> {
        let mut bits = Bits::new(payload)?;
        Self::read_ids(&mut bits)?;
        // How numbers are stored, and whether slices say when the bottom field is shown.
        bits.take(2)?;
        Self::read_groups(&mut bits)
    }

    fn read_groups(bits: &mut Bits<'_>) -> Result<(), Error> {
        if bits.number_to(7, "num_slice_groups_minus1")? > 0 {
            Err(Error::Unsupported(Feature::SliceGroups))
        } else {
            Ok(())
        }
    }

    /// `payload` is what the unit has after its first byte.
    pub(crate) fn read(payload: &[u8], set: &SequenceSet) -> Result<Self, Error> {
        let mut bits = Bits::new(payload)?;
        let (id, sequence) = Self::read_ids(&mut bits)?;
        let entropy = if bits.flag()? {
            Entropy::Cabac
        } else {
            Entropy::Cavlc
        };
        let has_bottom_order = bits.flag()?;
        Self::read_groups(&mut bits)?;
        let references = [
            1 + bits.small(31, "num_ref_idx_l0_default_active_minus1")?,
            1 + bits.small(31, "num_ref_idx_l1_default_active_minus1")?,
        ];
        let is_weighted = bits.flag()?;
        let mix = match bits.take(2)? {
            0 => Mix::Even,
            1 => Mix::Stored,
            2 => Mix::ByDistance,
            _ => return Err(Error::Value("weighted_bipred_idc")),
        };
        let finest = -set.quantizer_offset();
        let quantizer = 26 + bits.signed_in(finest - 26, 25, "pic_init_qp_minus26")?;
        // Only slices of type SP and SI have it.
        bits.signed_in(-26, 25, "pic_init_qs_minus26")?;
        let blue = bits.signed_in(-12, 12, "chroma_qp_index_offset")?;
        let has_deblocking = bits.flag()?;
        let is_intra_constrained = bits.flag()?;
        let has_redundant = bits.flag()?;
        // Only the High profiles have the rest.
        let has_more = bits.is_more();
        let has_eight = has_more && bits.flag()?;
        let scaling = if has_more && bits.flag()? {
            let eights = if has_eight { set.eights() } else { 0 };
            let fallback = match &set.scaling {
                Some(lists) => Fallback::Sequence(lists),
                None => Fallback::Default,
            };
            Scaling::read(&mut bits, eights, fallback)?
        } else {
            set.scaling.unwrap_or(Scaling::FLAT)
        };
        let red = if has_more {
            bits.signed_in(-12, 12, "second_chroma_qp_index_offset")?
        } else {
            blue
        };
        bits.finish()?;
        Ok(Self {
            id,
            sequence,
            entropy,
            has_bottom_order,
            references,
            is_weighted,
            mix,
            quantizer,
            chroma_offsets: [blue, red],
            has_deblocking,
            is_intra_constrained,
            has_redundant,
            has_extension: has_more,
            has_eight,
            scaling,
        })
    }
}
