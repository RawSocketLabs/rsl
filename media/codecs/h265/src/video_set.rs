//! Video parameter set (VPS), sections 7.3.2.1 and 7.4.3.1.

use alloc::vec::Vec;

use crate::bits::Bits;
use crate::timing::Hrd;
use crate::{Error, Kind, Ordering, ProfileTierLevel, Timing, Unit};

/// Layer organization, buffering limits and clock shared by sequences.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct VideoSet {
    /// The number used to refer to this set, from 0 to 15.
    pub id: u8,

    /// Whether the base layer is described as internal to the bitstream.
    pub base_layer_internal: bool,

    /// Whether a base layer is available, internally or externally.
    pub base_layer_available: bool,

    /// Maximum number of layers (`vps_max_layers_minus1` plus one).
    pub layers: u8,

    /// Whether lower temporal sublayers can always switch up.
    pub temporal_nesting: bool,

    /// General profile for the layer set.
    pub profile: ProfileTierLevel,

    /// Limits for each temporal sublayer, starting at zero. The length is
    /// the maximum number of temporal sublayers, from one to seven.
    /// When [`Self::base_layer_internal`] is false, these fields are
    /// placeholders and a decoder must ignore them.
    pub ordering: Vec<Ordering>,

    /// Highest layer identifier allowed in this bitstream.
    pub max_layer_id: u8,

    /// One mask per layer set. Bit 0 represents layer 0. The first set
    /// always consists of the base layer alone.
    pub layer_sets: Vec<u64>,

    /// Video clock, when present.
    pub timing: Option<Timing>,

    /// Number of uninterpreted extension bits, excluding the trailing bits.
    /// Absent when `vps_extension_flag` is clear.
    pub extension_bits: Option<usize>,
}

impl VideoSet {
    /// Reads a base-layer video parameter set. Consumes sublayer profiles
    /// and HRD schedules without retaining them. Extension bits following
    /// a set extension flag are skipped.
    ///
    /// # Errors
    ///
    /// If this is another kind of unit, belongs to an enhancement layer,
    /// exceeds 32 MiB, or has missing or invalid fields.
    pub fn new(unit: &Unit<'_>) -> Result<Self, Error> {
        let payload = unit.parameter(Kind::VideoSet)?;
        let bits = &mut Bits::new(&payload)?;
        let id = bits.byte(4)?;
        let base_layer_internal = bits.flag()?;
        let base_layer_available = bits.flag()?;
        let layers = bits.byte(6)? + 1;
        if !base_layer_internal && layers == 1 {
            return Err(Error::Value("vps_max_layers_minus1"));
        }
        let (sublayers, temporal_nesting) = Ordering::sublayers(bits)?;

        // A base-layer decoder ignores the reserved word and permits
        // the reserved layer count and identifier values (section 7.4.3.1).
        bits.skip(16)?;
        let profile = ProfileTierLevel::in_set(bits, sublayers)?;
        let ordering = Ordering::read(bits, sublayers)?;
        let max_layer_id = bits.byte(6)?;
        let layer_sets = Self::layer_sets(bits, max_layer_id, layers)?;
        let timing = if bits.flag()? {
            let clock = Timing::read(bits)?;
            Self::schedules(bits, layer_sets.len(), base_layer_internal, sublayers)?;
            Some(clock)
        } else {
            None
        };
        let extension_bits = if bits.flag()? {
            Some(bits.remaining())
        } else {
            bits.finish()?;
            None
        };
        Ok(Self {
            id,
            base_layer_internal,
            base_layer_available,
            layers,
            temporal_nesting,
            profile,
            ordering,
            max_layer_id,
            layer_sets,
            timing,
            extension_bits,
        })
    }

    fn layer_sets(bits: &mut Bits<'_>, highest: u8, layers: u8) -> Result<Vec<u64>, Error> {
        let extra = bits.limited(1023, "vps_num_layer_sets_minus1")?;
        let mut sets = Vec::with_capacity(extra as usize + 1);
        sets.push(1);
        for _ in 0..extra {
            let mut mask = 0_u64;
            for layer in 0..=highest {
                if bits.flag()? {
                    mask |= 1 << layer;
                }
            }
            if mask == 0 || mask.count_ones() > u32::from(layers) {
                return Err(Error::Value("layer_id_included_flag"));
            }
            sets.push(mask);
        }
        if extra != 0 {
            let mut sorted = sets.clone();
            sorted.sort_unstable();
            sorted.dedup();
            if sorted.len() != sets.len() {
                return Err(Error::Value("duplicate layer set"));
            }
        }
        Ok(sets)
    }

    fn schedules(
        bits: &mut Bits<'_>,
        sets: usize,
        internal: bool,
        sublayers: u8,
    ) -> Result<(), Error> {
        let count = bits.ue()? as usize;
        if count > sets {
            return Err(Error::Value("vps_num_hrd_parameters"));
        }
        let mut seen = [false; 1024];
        let mut hrd = Hrd::default();
        for i in 0..count {
            let index = bits.ue()? as usize;
            if index >= sets || (!internal && index == 0) || seen[index] {
                return Err(Error::Value("hrd_layer_set_idx"));
            }
            seen[index] = true;
            let common = i == 0 || bits.flag()?;
            hrd.read(bits, common, sublayers)?;
        }
        Ok(())
    }
}
