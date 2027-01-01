//! Turn a length-prefixed AVC sample into a self-delimiting access unit.
//! Preserve all coded bytes, including emulation prevention and SEI messages.

use media_h264::{
    Entropy, Interlacing, Kind, Mix, PictureSet, SequenceSet, Sets, Setup, SizeLen, Slice,
    SliceKind, Unit, Units,
};
use media_mpegts::AvcAccessUnit;
use media_picture::Layout;

use media_isobmff::{Code, Entry};

use crate::Refusal;
use crate::input::Input;
use crate::thumbnail::View;

/// The parts of one checked picture needed for delivery.
pub(super) struct Picture<'a> {
    /// Optional access unit delimiter.
    delimiter: Option<&'a [u8]>,

    /// SEI carrying the buffering period, if any.
    period: Option<&'a [u8]>,

    /// A complete IDR picture, independent of the file's sync flag.
    pub(super) random_access: bool,
}

/// A fixed AVC configuration and one reusable Annex B access unit.
pub(super) struct Avc<'a> {
    /// Length prefixes and the parameter sets to repeat before IDRs.
    setup: Setup<'a>,

    /// Parsed parameter sets for checking picture boundaries.
    sets: Sets,

    /// Last slice of the preceding sample, for checking the next boundary.
    last: Option<Slice>,

    /// Profile, constraints and level shared by all sequences.
    pub(super) profile: [u8; 3],

    /// Start codes, headers and the current picture.
    bytes: Vec<u8>,
}

impl<'a> Avc<'a> {
    pub(super) fn from_entry(
        entry: &'a Entry,
        view: &View,
        program_clock: bool,
    ) -> Result<Self, Refusal> {
        let config = entry.get(Code::AVCC).filter(|_| {
            entry
                .atoms
                .iter()
                .filter(|atom| atom.code == Code::AVCC)
                .count()
                == 1
        });
        let record = config.ok_or_else(|| Refusal::Setup("H.264".into()))?;
        let setup = Setup::new(record)?;
        let profile = [record[1], record[2], record[3]];
        if !Self::profile_fields(profile) {
            return Err(Refusal::TransportPicture);
        }
        let mut sets = Sets::new();
        let mut size = 7;
        let mut sequences = 0;
        let mut pictures = 0;
        for unit in &setup.sets {
            Self::check(unit.bytes)?;

            // Parameter sets must end in the byte containing rbsp_stop_one_bit.
            // A final escape after two zeros hides zero padding from the raw
            // last-byte check. Only CABAC slices can carry such zero words.
            //~ models itu-t-h264#7.3.2.11
            if unit.bytes.ends_with(&[0, 0, 3]) {
                return Err(Refusal::TransportPicture);
            }
            match unit.kind {
                Kind::SequenceSet if unit.importance != 0 => sequences += 1,
                Kind::PictureSet if unit.importance != 0 => pictures += 1,
                _ => return Err(Refusal::TransportPicture),
            }
            size += 2 + unit.bytes.len();
            sets.add(unit)?;
        }

        // The optional four-byte high-profile suffix ends with a count
        // of SPS extensions. Auxiliary pictures are outside this writer.
        // Check every set that will go on the wire, even if no slice
        // selects it. Repeated IDs would hide earlier entries in Sets.
        if !matches!(&record[size..], [] | [_, _, _, 0])
            || setup.size_len == SizeLen::Three
            || pictures == 0
            || sequences == 0
            || sequences != sets.sequences().count()
            || pictures != sets.pictures().len()
        {
            return Err(Refusal::TransportPicture);
        }
        for picture in sets.pictures() {
            if !Self::permits_picture(profile, picture?) {
                return Err(Refusal::TransportPicture);
            }
        }
        for sequence in sets.sequences() {
            if [sequence.profile, sequence.constraints, sequence.level] != profile
                || sequence.interlacing != Interlacing::None
                || sequence.has_separate_planes
                || !Self::permits_sequence(sequence)
            {
                return Err(Refusal::TransportPicture);
            }
            let vui = sequence.usability.as_ref();

            // The program clock requires timing for this low-delay case.
            //~ models itu-t-h222-0#2.14.1
            if program_clock
                && vui.is_some_and(|v| v.low_delay_hrd == Some(true) && v.timing.is_none())
            {
                return Err(Refusal::TransportTiming);
            }
            let pixels = vui
                .and_then(|v| v.aspect)
                .map(|(x, y)| (u64::from(x), u64::from(y)));
            view.for_transport(&sequence.format(), pixels)?;
        }
        Ok(Self {
            setup,
            sets,
            last: None,
            profile,
            bytes: Vec::new(),
        })
    }

    /// Only advertise ordinary single-view AVC profiles. Check the fields
    /// that are repeated verbatim in the program descriptor and in SDP.
    /// This does not certify encoder bit rate or decoder buffer conformance.
    //~ models itu-t-h264#7.4.2.1
    //~ models rfc6184#8.1
    const fn profile_fields([id, flags, level]: [u8; 3]) -> bool {
        if flags & 3 != 0 {
            return false;
        }

        // Level 1b uses level 1.1 with constraint_set3_flag in the
        // original profiles and level_idc 9 in the High family.
        let original = matches!(id, 66 | 77 | 88);
        if !matches!(level, 10..=13 | 20..=22 | 30..=32 | 40..=42 | 50..=52 | 60..=62)
            && (original || level != 9)
        {
            return false;
        }
        match id {
            66 => flags & 0x0c == 0 && (level == 11 || flags & 0x10 == 0),
            77 | 88 => level == 11 || flags & 0x10 == 0,
            100 => flags & 0xe0 == 0,
            110 => flags & 0xe4 == 0,
            122 | 244 => flags & 0xec == 0,
            44 => flags == 0x10,
            _ => false,
        }
    }

    /// The original profiles use `constraint_set3_flag` for level 1b.
    /// In the High family the same bit declares an Intra stream.
    const fn intra(sequence: &SequenceSet) -> bool {
        !matches!(sequence.profile, 66 | 77 | 88) && sequence.constraints & 0x10 != 0
    }

    /// H.264 Annex A.2.3 to A.2.11. Check the decoded sequence fields
    /// before publishing a profile, including the Intra buffer limits.
    fn permits_sequence(sequence: &SequenceSet) -> bool {
        if Self::intra(sequence) {
            let limits = sequence.usability.as_ref().and_then(|v| v.buffering);
            if sequence.references != 0 || limits.is_some_and(|b| b.held != 0 || b.reordered != 0) {
                return false;
            }
        }
        let depth = sequence.luma_bits.max(sequence.chroma_bits);
        let low = matches!(sequence.layout, Layout::Gray | Layout::Yuv420);
        match sequence.profile {
            66 | 77 | 88 => {
                (sequence.profile != 88 && sequence.constraints & 0x20 == 0)
                    || sequence.has_coarse_direct
            }
            100 => low && depth == 8 && !sequence.has_lossless,
            110 => low && depth <= 10 && !sequence.has_lossless,
            122 => {
                (low || sequence.layout == Layout::Yuv422) && depth <= 10 && !sequence.has_lossless
            }
            44 | 244 => true,
            _ => false,
        }
    }

    /// All pictures share the advertised profile. Check even unused sets
    /// because they are repeated before each IDR (H.264 §7.4.1.2.1, Annex A.2).
    fn permits_picture([id, flags, _]: [u8; 3], picture: &PictureSet) -> bool {
        let baseline = id == 66 || flags & 0x80 != 0;
        let main = id == 77 || flags & 0x40 != 0;
        let extended = id == 88 || flags & 0x20 != 0;
        let cavlc = baseline || extended || id == 44;
        let allows_redundant = !main && matches!(id, 66 | 88);
        (!cavlc || picture.entropy == Entropy::Cavlc)
            && (!baseline || (!picture.is_weighted && picture.mix == Mix::Even))
            && (allows_redundant || !picture.has_redundant)
            && (!matches!(id, 66 | 77 | 88) || !picture.has_extension)
    }

    /// Checking slice types alone would miss non-IDR I pictures.
    fn permits_slice(slice: &Slice) -> bool {
        let sequence = &slice.sequence;
        let no_b = sequence.profile == 66 || sequence.constraints & 0x84 != 0;
        (!Self::intra(sequence) || slice.idr.is_some()) && (!no_b || slice.kind != SliceKind::B)
    }

    /// Check slice headers, including those of multi-slice pictures.
    /// No entropy decoding or motion compensation is needed.
    //~ models itu-t-h264#7.4.1.2
    pub(super) fn inspect<'s>(&mut self, sample: &'s [u8]) -> Result<Picture<'s>, Refusal> {
        let mut delimiter = None;
        let mut messages = Messages::default();
        let mut previous: Option<Slice> = None;
        let mut filler = false;
        for unit in Units::sized(sample, self.setup.size_len) {
            let unit = unit?;
            Self::check(unit.bytes)?;
            match unit.kind {
                // Some MP4 muxers prepend encoder SEI to the first sample.
                // Move its one delimiter ahead of that SEI for Annex B.
                Kind::Delimiter
                    if previous.is_none()
                        && delimiter.is_none()
                        && matches!(unit.bytes, [9, value] if value & 31 == 16) =>
                {
                    delimiter = Some(unit.bytes);
                }
                Kind::Information if previous.is_none() && unit.importance == 0 => {
                    messages.add(unit)?;
                }
                Kind::Slice | Kind::IdrSlice if !filler => {
                    let slice = self.sets.slice(&unit)?;

                    // Escaped trailing zero words belong only to CABAC.
                    //~ models itu-t-h264#7.3.2.10
                    if !Self::permits_slice(&slice)
                        || (slice.picture.entropy == Entropy::Cavlc
                            && unit.bytes.ends_with(&[0, 0, 3]))
                        || delimiter.is_some_and(|aud| !Self::permits(aud[1] >> 5, slice.kind))
                        || slice.redundant != 0
                        || (slice.idr.is_some()
                            && (unit.importance == 0 || slice.kind != SliceKind::I))
                    {
                        return Err(Refusal::TransportPicture);
                    }
                    if let Some(before) = &previous {
                        if slice.starts_picture(before) || slice.first <= before.first {
                            return Err(Refusal::SeveralImages);
                        }
                    } else if slice.first != 0
                        || self.last.as_ref().is_some_and(|last| {
                            // Only an IDR may start another coded sequence.
                            //~ models itu-t-h264#7.4.1.2
                            !slice.starts_picture(last)
                                || match slice.idr {
                                    Some(id) => last.idr == Some(id),
                                    None => last.sequence.id != slice.sequence.id,
                                }
                        })
                    {
                        return Err(Refusal::TransportPicture);
                    }
                    previous = Some(slice);
                }
                // Filler has zero importance and a byte-aligned stop bit.
                //~ models itu-t-h264#7.3.2.7
                Kind::Filler if previous.is_some() => {
                    if !matches!(unit.bytes, [12, data @ .., 0x80] if data.iter().all(|&b| b == 0xff))
                    {
                        return Err(Refusal::TransportPicture);
                    }
                    filler = true;
                }
                _ => return Err(Refusal::TransportPicture),
            }
        }
        let last = previous.ok_or(Refusal::EmptyFrame)?;
        let random_access = last.idr.is_some();
        let period = messages.check(&last)?;
        self.last = Some(last);
        Ok(Picture {
            delimiter,
            period,
            random_access,
        })
    }

    pub(super) fn picture(
        &mut self,
        sample: &[u8],
        pts: u64,
        dts: u64,
    ) -> Result<AvcAccessUnit<'_>, Refusal> {
        let first = self.last.is_none();
        let Picture {
            delimiter,
            period,
            random_access,
        } = self.inspect(sample)?;
        if first && !random_access {
            return Err(media_mpegts::MuxError::Start.into());
        }

        // Repeat the parameter sets before any SEI that might refer to
        // them. Never infer random access from the MP4 sync table alone.
        self.bytes.clear();
        Self::append(&mut self.bytes, delimiter.unwrap_or(&[9, 0xf0]))?;
        if random_access {
            for unit in &self.setup.sets {
                Self::append(&mut self.bytes, unit.bytes)?;
            }
        }
        if let Some(bytes) = period {
            Self::append(&mut self.bytes, bytes)?;
        }
        for unit in Units::sized(sample, self.setup.size_len) {
            let Unit { kind, bytes, .. } = unit?;
            if kind != Kind::Delimiter && Some(bytes) != period {
                Self::append(&mut self.bytes, bytes)?;
            }
        }
        Ok(AvcAccessUnit {
            bytes: &self.bytes,
            pts,
            dts,
            random_access,
        })
    }

    /// Table 7-5 of H.264. Switching slices are already unsupported by the reader.
    //~ models itu-t-h264#7.4.2.4
    const fn permits(primary: u8, slice: SliceKind) -> bool {
        match slice {
            SliceKind::I => matches!(primary, 0..=2 | 5..=7),
            SliceKind::P => matches!(primary, 1 | 2 | 6 | 7),
            SliceKind::B => matches!(primary, 2 | 7),
        }
    }

    /// A start code inside a sized NAL
    /// unit would split it. A final zero becomes padding in Annex B.
    //~ models itu-t-h264#7.4.1
    fn check(bytes: &[u8]) -> Result<(), Refusal> {
        let bad_escape = |(i, group): (usize, &[u8])| match group {
            [0, 0, 0..=2] => true,
            [0, 0, 3] => bytes.get(i + 3).is_some_and(|&next| next > 3),
            _ => false,
        };
        if bytes.len() < 2 || bytes.ends_with(&[0]) || bytes.windows(3).enumerate().any(bad_escape)
        {
            return Err(Refusal::TransportPicture);
        }
        Ok(())
    }

    /// Bound expanded pictures including delimiters and parameter sets.
    fn append(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), Refusal> {
        let size = 4 + bytes.len();
        let total = out.len() as u64 + size as u64;
        if total > Input::LARGEST_FRAME || out.try_reserve(size).is_err() {
            return Err(Refusal::LargeFrame { bytes: total });
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(bytes);
        Ok(())
    }
}

/// Supplemental messages that affect sequence activation in one access unit.
#[derive(Default)]
struct Messages<'a> {
    /// Number of SEI units already seen.
    count: usize,

    /// Whether the first unit contains only the x264 encoder identification.
    encoder: bool,

    /// Sequence identifier and complete NAL unit of the buffering period.
    period: Option<(u8, &'a [u8])>,

    /// A recovery point can require a buffering period even without an IDR.
    recovery: bool,
}

impl<'a> Messages<'a> {
    /// UUID of the encoder information x264 puts before the first access unit.
    const X264: [u8; 16] = 0xdc45_e9bd_e6d9_48b7_962c_d820_d923_eeef_u128.to_be_bytes();

    /// A buffering period must be the first message in the first SEI.
    /// Some MP4 files prepend the x264 identification before that unit
    /// and even before the AUD. Only move a standalone period past it.
    //~ models itu-t-h264#7.4.1.2
    fn add(&mut self, unit: Unit<'a>) -> Result<(), Refusal> {
        let sei = unit.sei()?.ok_or(Refusal::TransportPicture)?;
        if let Some(id) = sei.buffering_period {
            if self.count != 0 && !(self.count == 1 && self.encoder && sei.messages == 1) {
                return Err(Refusal::TransportPicture);
            }
            self.period = Some((id, unit.bytes));
        }
        if self.count == 0 {
            self.encoder = sei.unregistered == Some(Self::X264);
        }
        self.count += 1;
        self.recovery |= sei.recovery_point;
        Ok(())
    }

    /// H.264 D.2.2 and E.2.1. No external HRD configuration is supplied.
    fn check(self, picture: &Slice) -> Result<Option<&'a [u8]>, Refusal> {
        let hrd = picture
            .sequence
            .usability
            .as_ref()
            .is_some_and(|v| v.low_delay_hrd.is_some());
        match self.period {
            Some((id, bytes)) if hrd && id == picture.sequence.id => Ok(Some(bytes)),
            None if !hrd || (picture.idr.is_none() && !self.recovery) => Ok(None),
            _ => Err(Refusal::TransportPicture),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Avc;

    #[test]
    fn level_1b_and_profile_specific_constraints() {
        for id in [66, 77, 88] {
            assert!(Avc::profile_fields([id, 0x10, 11]));
            assert!(!Avc::profile_fields([id, 0x10, 12]));
            assert!(!Avc::profile_fields([id, 0, 9]));
        }
        for id in [100, 110, 122, 244] {
            assert!(Avc::profile_fields([id, 0x10, 9]));
            assert!(!Avc::profile_fields([id, 0x80, 11]));
        }
        for id in [66, 77, 88, 100, 110, 122, 244] {
            assert_eq!(
                Avc::profile_fields([id, 8, 30]),
                matches!(id, 77 | 88 | 100 | 110)
            );
            assert_eq!(
                Avc::profile_fields([id, 4, 30]),
                matches!(id, 77 | 88 | 100)
            );
        }
        assert!(Avc::profile_fields([44, 0x10, 30]));
        assert!(!Avc::profile_fields([44, 0, 30]));
    }
}
