//! What a copy or a seek needs from length-prefixed HEVC access units.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io;
use std::ops::Range;

use media_h265::{Kind, Sets, Setup, Unit, Units};
use media_isobmff::{Code, Entry};
use media_matroska::Track;
use media_types::{Packet, Packing};

use crate::Codec;
use crate::input::Input;
use crate::splice::lane::Lane;

/// The leading pictures of an access point (H.265, 8.1.3). A CRA inside
/// a sequence keeps its leading pictures. One after EOS starts a new sequence.
#[derive(Default)]
enum Access {
    /// No picture since the beginning or the last end marker.
    #[default]
    Start,

    /// A broken link or an initial CRA suppresses associated RASL pictures.
    SkipRasl,

    /// No suppression at this position.
    Normal,
}

/// The information needed from a packet, without decoding its slices.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Facts {
    /// Parameter sets are present, or incomplete framing prevents ruling them out.
    pub(crate) sets: bool,

    /// At least one earlier in-band set has not been replaced before the
    /// picture. A copy starting here could select an older configuration.
    pub(crate) needs_earlier: bool,

    /// A skipped leading picture or one with `pic_output_flag` equal to zero.
    pub(crate) suppressed: bool,

    /// NAL unit type of the first slice. Only an IRAP can restart a lace.
    pub(crate) slice: Option<u8>,
}

/// One per HEVC track. Header inspection never needs the slice payload.
pub(crate) struct Headers {
    /// Width of each NAL unit length.
    width: usize,

    /// Access point in decoding order, independent of where a player seeks.
    access: Access,

    /// Only picture parameter sets are needed to read `pic_output_flag`.
    pictures: Sets,

    /// The last unit of each kind and ID supplied by the track.
    defaults: BTreeMap<u32, Box<[u8]>>,

    /// IDs overriding those defaults. Bits 0..16, 16..32 and 32..96 are VPS, SPS and PPS.
    in_band: u128,

    /// Remaining work on data stored once but repeated in many packets.
    repeated: usize,
}

impl Access {
    /// Whether this first slice belongs to a suppressed picture.
    fn picture(&mut self, kind: u8) -> bool {
        match kind {
            16..=18 => *self = Self::SkipRasl,
            21 if matches!(self, Self::Start) => *self = Self::SkipRasl,
            6..=9 => return kind >= 8 && matches!(self, Self::SkipRasl),
            _ => *self = Self::Normal,
        }
        false
    }
}

impl Headers {
    pub(crate) fn new(setup: &[u8]) -> Option<Self> {
        let &[1, ..] = setup else {
            return None;
        };
        let width = usize::from(setup.get(21)? & 3) + 1;
        let mut pictures = Sets::new();
        let mut defaults = BTreeMap::new();
        if let Ok(config) = Setup::new(setup) {
            for array in &config.arrays {
                for unit in array.units().flatten().filter(|unit| unit.layer == 0) {
                    if unit.kind == Kind::PictureSet {
                        let _ = pictures.add(&unit);
                    }
                    if let Some(id) = Self::id(&unit) {
                        defaults.insert(id, Box::from(unit.bytes));
                    }
                }
            }
        }
        Some(Self {
            width,
            access: Access::Start,
            pictures,
            defaults,
            in_band: 0,
            repeated: 32 << 20,
        })
    }

    pub(crate) fn of(track: &Track) -> Option<Self> {
        if track.codec != "V_MPEGH/ISO/HEVC" {
            return None;
        }
        Self::new(track.setup()?.as_ref())
    }

    /// Charge restored bytes beyond the first length and header. A
    /// stripped length prefix costs constant work per packet. A shared
    /// sequence of whole units must not multiply the work by the number
    /// of frames. Limit those extra bytes to 32 MiB per track walk.
    fn charge(&mut self, prefix: usize) -> io::Result<()> {
        let excess = prefix.saturating_sub(self.width + 2);
        self.repeated = self.repeated.checked_sub(excess).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "repeated HEVC headers exceed 32 MiB",
            )
        })?;
        Ok(())
    }

    /// An empty hev1 record can still initialize a decoder if the first
    /// retained slice resolves its PPS, SPS and VPS from earlier units of
    /// that sample. A truncated length or a later set cannot establish this.
    pub(crate) fn starts_in_band(
        input: &mut Input<'_>,
        config: &[u8],
        packet: &Packet,
    ) -> io::Result<bool> {
        let Ok(setup) = Setup::new(config) else {
            return Ok(false);
        };
        let Some(range) = packet.payload.ranges().next() else {
            return Ok(false);
        };
        if range.end > input.len || range.end.saturating_sub(range.start) > Input::LARGEST_FRAME {
            return Ok(false);
        }
        let mut sets = Sets::new();
        for unit in Units::sized(input.get(range)?, setup.size_len) {
            let Ok(unit) = unit else { return Ok(false) };
            if unit.layer != 0 {
                continue;
            }
            if matches!(unit.kind, Kind::Slice(_)) {
                return Ok(sets.slice(&unit).is_ok_and(|segment| segment.first));
            }
            if sets.add(&unit).is_err() {
                return Ok(false);
            }
        }
        Ok(false)
    }

    /// Walk samples in decode order, even across fragments. A change of
    /// description starts a new configuration. A visitor may stop early.
    pub(crate) fn samples(
        input: &mut Input<'_>,
        lane: &Lane<'_>,
        entries: &[Entry],
        mut visit: impl FnMut(usize, Facts) -> bool,
    ) -> io::Result<()> {
        let mut current = None;
        let mut headers = None;
        for (place, packet) in lane.packets().enumerate() {
            let entry = entries.get(packet.setup as usize);
            if current != Some(packet.setup) {
                current = Some(packet.setup);
                headers = entry
                    .filter(|entry| !entry.external && Codec::of_entry(entry) == Codec::H265)
                    .and_then(|entry| entry.get(Code::HVCC))
                    .and_then(Self::new);
            }
            let mut facts = Facts::default();
            if let (Some(headers), Some(entry)) = (&mut headers, entry) {
                let range = packet.payload.ranges().next().unwrap_or_default();
                facts = headers.inspect(input, range, &entry.packing)?;
            }
            if !visit(place, facts) {
                break;
            }
        }
        Ok(())
    }

    /// The range is known to fit the restored packet. Only one unit can
    /// cross the boundary between stripped bytes and bytes in the file.
    fn bytes<'a>(
        input: &'a mut Input<'_>,
        prefix: &'a [u8],
        at: u64,
        len: usize,
    ) -> io::Result<Cow<'a, [u8]>> {
        if len <= prefix.len() {
            return Ok(Cow::Borrowed(&prefix[..len]));
        }
        let rest = input.get(at..at + (len - prefix.len()) as u64)?;
        if prefix.is_empty() {
            return Ok(Cow::Borrowed(rest));
        }
        Ok(Cow::Owned([prefix, rest].concat()))
    }

    /// A distinct bit for each possible kind and ID, including PPS 63.
    fn id(unit: &Unit<'_>) -> Option<u32> {
        let start = match unit.kind {
            Kind::VideoSet => 0,
            Kind::SequenceSet => 16,
            Kind::PictureSet => 32,
            _ => return None,
        };
        Some(start + u32::from(unit.parameter_set_id()?))
    }

    /// Repeating or restoring the track's own bytes needs no earlier
    /// packet. An unreadable ID cannot supersede a known one.
    fn parameter(&mut self, unit: &Unit<'_>, length: u64) -> u128 {
        if unit.kind == Kind::PictureSet {
            let _ = self.pictures.add(unit);
        }
        let Some(id) = Self::id(unit) else {
            self.in_band |= 1 << 96;
            return 0;
        };
        let bit = 1_u128 << id;
        if length == unit.bytes.len() as u64
            && self.defaults.get(&id).map(AsRef::as_ref) == Some(unit.bytes)
        {
            self.in_band &= !bit;
        } else {
            self.in_band |= bit;
        }
        bit
    }

    /// A frame in a Matroska block or an MP4 sample occupies one range.
    /// Matroska can store the beginning of every frame just once in the track.
    /// Read lengths, headers and picture parameter sets. The walk is
    /// linear in the number of units, including suffixes after the picture.
    pub(crate) fn inspect(
        &mut self,
        input: &mut Input<'_>,
        frame: Range<u64>,
        packing: &Packing,
    ) -> io::Result<Facts> {
        let prefix = match packing {
            Packing::Whole => &[][..],
            Packing::Stripped(bytes) => bytes,
            _ => return Ok(Facts::default()),
        };
        if frame.end > input.len || frame.start > frame.end {
            return Ok(Facts::default());
        }
        self.charge(prefix.len())?;
        let mut prefix = prefix;
        let mut at = frame.start;
        let mut found = Facts::default();
        let mut needed = self.in_band;
        let mut picture = false;
        while !prefix.is_empty() || at < frame.end {
            let left = (frame.end - at).saturating_add(prefix.len() as u64);
            if left < self.width as u64 {
                found.sets = true;
                break;
            }
            let length = Self::bytes(input, prefix, at, self.width)?;
            let len = length
                .iter()
                .fold(0_u64, |n, &byte| n * 256 + u64::from(byte));
            let next = len + self.width as u64;
            if next > left {
                found.sets = true;
                break;
            }

            // Even a broken header has a known end. A valid replacement
            // or the first slice can still follow it in the same packet.
            let peek = usize::try_from(next.min(self.width as u64 + 6)).expect("at most ten");
            let head = Self::bytes(input, prefix, at, peek)?;
            let header = &head[self.width..];
            found.sets |= len < 2 || matches!((header[0] >> 1) & 63, 32..=34);
            if let Ok(unit) = Unit::new(header)
                && unit.layer == 0
            {
                match unit.kind {
                    Kind::EndOfSequence | Kind::EndOfStream => self.access = Access::Start,
                    Kind::Slice(n) if !picture && len >= 3 && header[2] >= 128 => {
                        found.slice = Some(n);
                        found.needs_earlier = needed != 0;
                        found.suppressed = self.access.picture(n)
                            || self.pictures.first_slice_output(&unit) == Ok(Some(false));
                        picture = true;
                    }
                    Kind::VideoSet | Kind::SequenceSet | Kind::PictureSet => {
                        // 102 unescaped bytes plus worst-case emulation prevention
                        // cover every set ID. Compare up to the largest hvcC
                        // entry and parse a PPS up to the decoder limit.
                        let limit = if (unit.kind == Kind::PictureSet && len <= 32 << 20)
                            || (!self.defaults.is_empty() && u16::try_from(len).is_ok())
                        {
                            len
                        } else {
                            len.min(160)
                        };
                        let take = self.width + usize::try_from(limit).expect("at most 32 MiB");
                        let data = Self::bytes(input, prefix, at, take)?;
                        if let Ok(set) = Unit::new(&data[self.width..]) {
                            needed &= !self.parameter(&set, len);
                        }
                    }
                    _ => {}
                }
            }
            let skipped = next.min(prefix.len() as u64);
            prefix = &prefix[usize::try_from(skipped).expect("within prefix")..];
            at += next - skipped;
        }
        if !picture {
            found.needs_earlier = needed != 0;
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_shared_header_has_one_budget_across_the_track() {
        let mut setup = [0; 23];
        setup[0] = 1;
        setup[21] = 3;
        let mut headers = Headers::new(&setup).unwrap();
        for _ in 0..32 {
            headers.charge((1 << 20) + 6).unwrap();
        }
        headers.charge(6).unwrap();
        assert_eq!(
            headers.charge(7).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn leading_pictures_follow_the_latest_access_point() {
        let mut access = Access::Start;
        for (kind, suppressed) in [
            (21, false),
            (8, true),
            (7, false),
            (9, true),
            (1, false),
            (21, false),
            (8, false),
            (16, false),
            (9, true),
            (21, false),
            (9, false),
        ] {
            assert_eq!(access.picture(kind), suppressed, "NAL unit {kind}");
        }
    }
}
