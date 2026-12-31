//! Turn a length-prefixed AVC sample into a self-delimiting access unit.
//! Preserve all coded bytes, including emulation prevention and SEI messages.

use media_h264::{Interlacing, Kind, Sets, Setup, SizeLen, Slice, SliceKind, Unit, Units};
use media_mpegts::AvcAccessUnit;

use crate::Refusal;
use crate::input::Input;
use crate::thumbnail::View;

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
    pub(super) fn new(record: &'a [u8], view: &View) -> Result<Self, Refusal> {
        let setup = Setup::new(record)?;
        let profile = [record[1], record[2], record[3]];
        let mut sets = Sets::new();
        let mut size = 7;
        let mut sequences = 0;
        let mut pictures = 0;
        for unit in &setup.sets {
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
        if !matches!(&record[size..], [] | [_, _, _, 0])
            || setup.size_len == SizeLen::Three
            || pictures == 0
            || sequences == 0
            || sequences != sets.sequences().count()
        {
            return Err(Refusal::TransportPicture);
        }
        for sequence in sets.sequences() {
            if [sequence.profile, sequence.constraints, sequence.level] != profile
                || sequence.interlacing != Interlacing::None
                || sequence.has_separate_planes
            {
                return Err(Refusal::TransportPicture);
            }
            let vui = sequence.usability.as_ref();

            // Longer presentation gaps are already excluded by Timing.
            //~ models itu-t-h222-0#2.14.1
            if vui.is_some_and(|v| v.low_delay_hrd == Some(true) && v.timing.is_none()) {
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

    /// Check slice headers, including those of multi-slice pictures.
    /// No entropy decoding or motion compensation is needed.
    //~ models itu-t-h264#7.4.1.2
    pub(super) fn picture(
        &mut self,
        sample: &[u8],
        pts: u64,
        dts: u64,
    ) -> Result<AvcAccessUnit<'_>, Refusal> {
        let units = || Units::sized(sample, self.setup.size_len);
        let mut delimiter = None;
        let mut previous: Option<Slice> = None;
        let mut filler = false;
        for unit in units() {
            let unit = unit?;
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
                Kind::Information if previous.is_none() && unit.importance == 0 => {}
                Kind::Slice | Kind::IdrSlice if !filler => {
                    let slice = self.sets.slice(&unit)?;
                    if delimiter.is_some_and(|aud| !Self::permits(aud[1] >> 5, slice.kind))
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
                Kind::Filler if previous.is_some() && unit.importance == 0 => filler = true,
                _ => return Err(Refusal::TransportPicture),
            }
        }
        let last = previous.ok_or(Refusal::EmptyFrame)?;
        let random_access = last.idr.is_some();

        // Repeat the parameter sets before any SEI that might refer to
        // them. Never infer random access from the MP4 sync table alone.
        self.bytes.clear();
        Self::append(&mut self.bytes, delimiter.unwrap_or(&[9, 0xf0]))?;
        if random_access {
            for unit in &self.setup.sets {
                Self::append(&mut self.bytes, unit.bytes)?;
            }
        }
        for unit in units() {
            let Unit { kind, bytes, .. } = unit?;
            if kind != Kind::Delimiter {
                Self::append(&mut self.bytes, bytes)?;
            }
        }
        self.last = Some(last);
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

    /// Bound expanded pictures too. A start code inside a sized NAL
    /// unit would split it. A final zero becomes padding in Annex B.
    //~ models itu-t-h264#7.4.1
    fn append(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), Refusal> {
        let bad_escape = |(i, group): (usize, &[u8])| match group {
            [0, 0, 0..=2] => true,
            [0, 0, 3] => bytes.get(i + 3).is_some_and(|&next| next > 3),
            _ => false,
        };
        if bytes.len() < 2 || bytes.ends_with(&[0]) || bytes.windows(3).enumerate().any(bad_escape)
        {
            return Err(Refusal::TransportPicture);
        }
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
