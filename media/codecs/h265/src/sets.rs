//! Base-layer parameter sets and their activation (section 7.4.2.4).

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::bits::Bits;
use crate::{Error, Grid, Kind, PictureSet, ProfileTierLevel, SequenceSet, Setup, Unit, VideoSet};

/// Parameter sets in effect at a position in the stream. A new set
/// replaces the previous one with the same kind and number. References
/// between them are resolved only when needed.
#[derive(Clone, Debug, Default)]
pub struct Sets {
    /// Video parameter sets by ID, at most 16.
    videos: BTreeMap<u8, Saved<VideoSet>>,

    /// Sequence parameter sets by ID, at most 16.
    sequences: BTreeMap<u8, Saved<SequenceSet>>,

    /// Picture parameter sets by ID, at most 64.
    pictures: BTreeMap<u8, PictureSet>,
}

/// A VPS or SPS must stay identical throughout a coded video sequence,
/// including fields the decoder does not use (7.4.2.4.2).
#[derive(Clone, Debug)]
struct Saved<T> {
    /// Decoded fields used by the slice reader.
    fields: T,

    /// Payload without the two-byte NAL header. Valid parameter sets
    /// have a unique emulation prevention encoding.
    bytes: Vec<u8>,
}

/// The three sets selected by one picture parameter set ID and the
/// tile boundaries derived from this combination.
#[derive(Debug)]
#[non_exhaustive]
pub struct Resolved<'a> {
    /// Layer limits and clock.
    pub video: &'a VideoSet,

    /// Picture format and sequence coding tools.
    pub sequence: &'a SequenceSet,

    /// Defaults and overrides for this picture.
    pub picture: &'a PictureSet,

    /// CTB dimensions and tile scan order.
    pub grid: Grid,
}

impl Sets {
    /// No parameter sets yet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            videos: BTreeMap::new(),
            sequences: BTreeMap::new(),
            pictures: BTreeMap::new(),
        }
    }

    /// Start a stream with the parameter sets in its decoder configuration.
    /// Any of them can follow later in packets.
    ///
    /// # Errors
    ///
    /// On a malformed unit or an unsupported parameter set, as for [`Self::add`].
    pub fn from_setup(setup: &Setup<'_>) -> Result<Self, Error> {
        let mut sets = Self::new();
        for array in &setup.arrays {
            for unit in array.units() {
                sets.add(&unit?)?;
            }
        }
        Ok(sets)
    }

    /// Keep a new base-layer parameter set. Units of other kinds do nothing.
    ///
    /// # Errors
    ///
    /// On an invalid or unsupported set. If the replacement is broken but
    /// its ID is readable, discard the earlier set at that ID. A parameter
    /// set from an enhancement layer returns [`Error::Layer`] and leaves all
    /// base-layer sets in place.
    /// The saved VPS and SPS payloads together may occupy up to 32 MiB.
    pub fn add(&mut self, unit: &Unit<'_>) -> Result<(), Error> {
        self.update(unit).map(|_| ())
    }

    /// Whether the first slice requests picture output (7.3.6.1). A
    /// continuation returns `None`. The first six stored bytes of the unit,
    /// including its NAL header, suffice. Only the PPS needs to be loaded.
    ///
    /// This reads a prefix without validating the rest of the picture.
    /// Random access can independently suppress the output of a RASL.
    ///
    /// # Errors
    /// For a different kind or layer, a missing PPS, or invalid or
    /// incomplete fields up to and including `pic_output_flag`.
    pub fn first_slice_output(&self, unit: &Unit<'_>) -> Result<Option<bool>, Error> {
        let Kind::Slice(number) = unit.kind else {
            return Err(Error::Value("nal_unit_type"));
        };
        if unit.layer != 0 {
            return Err(Error::Layer(unit.layer));
        }

        // At most 2 initial bits, 13 for a PPS id up to 63, 7 reserved
        // bits, 3 for slice_type and one output bit. Before that last
        // bit there can be at most 6 + 7 + 2 consecutive zeros, so no
        // emulation prevention byte can interrupt a valid first slice.
        let mut bits = Bits::prefix(unit.bytes.get(2..).ok_or(Error::Short)?);
        if !bits.flag()? {
            return Ok(None);
        }
        if number >= 16 {
            bits.skip(1)?;
        }
        let id = bits.small(63, "slice_pic_parameter_set_id")?;
        let pps = self.pictures.get(&id).ok_or(Error::MissingPicture(id))?;
        bits.skip(u32::from(pps.extra_header_bits))?;
        let kind = bits.small(2, "slice_type")?;
        if number >= 16 && kind != 2 {
            return Err(Error::Value("slice_type"));
        }
        Ok(Some(!pps.output_flag_present || bits.flag()?))
    }

    /// Return the changed VPS or SPS ID. Identical repetitions do not
    /// invalidate a picture already decoded with that set.
    pub(crate) fn update(&mut self, unit: &Unit<'_>) -> Result<Option<u8>, Error> {
        match unit.kind {
            Kind::VideoSet => VideoSet::new(unit).and_then(|v| {
                let id = v.id;
                let old = self.videos.get(&id).map(|s| s.bytes.as_slice());
                let Some(bytes) = self.save(unit, old)? else {
                    return Ok(None);
                };
                self.videos.insert(id, Saved { fields: v, bytes });
                Ok(Some(id))
            }),
            Kind::SequenceSet => SequenceSet::new(unit).and_then(|s| {
                let id = s.id;
                let old = self.sequences.get(&id).map(|s| s.bytes.as_slice());
                let Some(bytes) = self.save(unit, old)? else {
                    return Ok(None);
                };
                self.sequences.insert(id, Saved { fields: s, bytes });
                Ok(Some(id))
            }),
            Kind::PictureSet => PictureSet::new(unit).map(|p| {
                self.pictures.insert(p.id, p);
                None
            }),
            _ => Ok(None),
        }
        .inspect_err(|_| self.invalidate(unit))
    }

    fn save(&self, unit: &Unit<'_>, old: Option<&[u8]>) -> Result<Option<Vec<u8>>, Error> {
        let bytes = &unit.bytes[2..];
        if old == Some(bytes) {
            return Ok(None);
        }
        let videos = self.videos.values().map(|s| s.bytes.len());
        let sequences = self.sequences.values().map(|s| s.bytes.len());
        let used = videos.chain(sequences).sum::<usize>() - old.map_or(0, <[u8]>::len);
        if used + bytes.len() > 32 << 20 {
            return Err(Error::Limit("parameter set storage"));
        }
        let mut saved = Vec::new();
        saved
            .try_reserve_exact(bytes.len())
            .map_err(|_| Error::Allocation)?;
        saved.extend_from_slice(bytes);
        Ok(Some(saved))
    }

    /// The stored video parameter sets in ID order.
    pub fn videos(&self) -> impl Iterator<Item = &VideoSet> {
        self.videos.values().map(|set| &set.fields)
    }

    /// The stored sequence parameter sets in ID order.
    pub fn sequences(&self) -> impl Iterator<Item = &SequenceSet> {
        self.sequences.values().map(|set| &set.fields)
    }

    /// The stored picture parameter sets in ID order.
    pub fn pictures(&self) -> impl Iterator<Item = &PictureSet> {
        self.pictures.values()
    }

    /// Follow the picture → sequence → video references at the current
    /// position. Checks temporal and buffering limits and the picture tools.
    /// Opaque extensions remain available as flags for inspection.
    ///
    /// # Errors
    ///
    /// If a referenced set is missing, its settings conflict with the
    /// others, or the tile grid exceeds the supported limits.
    pub fn resolve(&self, picture_id: u8) -> Result<Resolved<'_>, Error> {
        let picture = self
            .pictures
            .get(&picture_id)
            .ok_or(Error::MissingPicture(picture_id))?;
        let sequence = self
            .sequences
            .get(&picture.sequence_id)
            .map(|s| &s.fields)
            .ok_or(Error::MissingSequence(picture.sequence_id))?;
        let video = self
            .videos
            .get(&sequence.video_id)
            .map(|v| &v.fields)
            .ok_or(Error::MissingVideo(sequence.video_id))?;
        check_limits(video, sequence)?;
        let grid = picture.grid(sequence)?;
        Ok(Resolved {
            video,
            sequence,
            picture,
            grid,
        })
    }

    fn invalidate(&mut self, unit: &Unit<'_>) {
        let Some(id) = unit.parameter_set_id() else {
            return;
        };
        match unit.kind {
            Kind::VideoSet => {
                self.videos.remove(&id);
            }
            Kind::SequenceSet => {
                self.sequences.remove(&id);
            }
            Kind::PictureSet => {
                self.pictures.remove(&id);
            }
            _ => {}
        }
    }
}

/// Section 7.4.3.2.1. The VPS ordering fields are placeholders when
/// the base layer is external.
fn check_limits(video: &VideoSet, sequence: &SequenceSet) -> Result<(), Error> {
    if sequence.ordering.len() > video.ordering.len() {
        return Err(Error::Value("sps_max_sub_layers_minus1"));
    }
    if video.temporal_nesting && !sequence.temporal_nesting {
        return Err(Error::Value("sps_temporal_id_nesting_flag"));
    }
    if video.base_layer_internal {
        for (seq, max) in sequence.ordering.iter().zip(&video.ordering) {
            if seq.buffering > max.buffering {
                return Err(Error::Value("sps_max_dec_pic_buffering_minus1"));
            }
            if seq.reorder > max.reorder {
                return Err(Error::Value("sps_max_num_reorder_pics"));
            }
            if max.latency_increase_plus_one != 0
                && (seq.latency_increase_plus_one == 0
                    || seq.latency_increase_plus_one > max.latency_increase_plus_one)
            {
                return Err(Error::Value("sps_max_latency_increase_plus1"));
            }
        }
    }
    Ok(())
}

impl Unit<'_> {
    /// The ID of a base-layer VPS, SPS or PPS, if readable. This checks
    /// only the prefix through the ID. It can identify a damaged replacement
    /// without allocating or reading the rest of a large parameter set.
    /// Returns `None` for other kinds and layers.
    #[must_use]
    pub fn parameter_set_id(&self) -> Option<u8> {
        if self.layer != 0
            || !matches!(
                self.kind,
                Kind::VideoSet | Kind::SequenceSet | Kind::PictureSet
            )
        {
            return None;
        }

        // Even the longest base-layer SPS prefix needs at most
        // 1 + 12 + 2 + 7 × 12 bytes before its ID, then at most nine bits
        // for the ID. Stop at a broken escape rather than accepting an ID
        // across it or unescaping an oversized unit.
        let bytes = self.bytes.get(2..)?;
        let mut prefix = [0; 102];
        let mut len = 0;
        let mut zeros = 0;
        let mut partial = bytes.last() == Some(&0);
        for (i, &byte) in bytes.iter().enumerate() {
            if len == prefix.len() - 1 {
                partial = true;
                break;
            }
            if zeros == 2 && byte <= 3 {
                if byte != 3 || bytes.get(i + 1).is_none_or(|&next| next > 3) {
                    partial = true;
                    break;
                }
                zeros = 0;
                continue;
            }
            prefix[len] = byte;
            len += 1;
            zeros = if byte == 0 { zeros + 1 } else { 0 };
        }

        // Respect a real stop bit when the prefix is the whole payload.
        // A partial prefix can use every bit before the damaged suffix.
        if partial {
            prefix[len] = 0x80;
            len += 1;
        }
        let bits = &mut Bits::new(&prefix[..len]).ok()?;
        match self.kind {
            Kind::VideoSet => bits.byte(4).ok(),
            Kind::SequenceSet => {
                bits.skip(4).ok()?;
                let sublayers = bits.byte(3).ok()? + 1;
                bits.skip(1).ok()?;
                ProfileTierLevel::in_set(bits, sublayers).ok()?;
                bits.small(15, "sps_seq_parameter_set_id").ok()
            }
            Kind::PictureSet => bits.small(63, "pps_pic_parameter_set_id").ok(),
            _ => None,
        }
    }
}
