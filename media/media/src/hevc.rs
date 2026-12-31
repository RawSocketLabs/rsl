//! What a copy or a seek needs from length-prefixed HEVC access units.

use std::io;
use std::ops::Range;

use media_h265::{Kind, Unit};
use media_matroska::{Block, Track};
use media_types::Packing;

use crate::input::Input;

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
#[derive(Clone, Copy, Default)]
pub(crate) struct Facts {
    /// Parameter sets are present, or incomplete framing prevents ruling them out.
    pub(crate) sets: bool,

    /// A RASL that has no output at this position in the original stream.
    pub(crate) suppressed: bool,
}

/// One per HEVC track. Header inspection never needs the slice payload.
pub(crate) struct Headers {
    /// Width of each NAL unit length.
    width: usize,

    /// Access point in decoding order, independent of where a player seeks.
    access: Access,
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
        Some(Self {
            width,
            access: Access::Start,
        })
    }

    pub(crate) fn of(track: &Track) -> Option<Self> {
        if track.codec != "V_MPEGH/ISO/HEVC" {
            return None;
        }
        Self::new(track.setup()?.as_ref())
    }

    /// The first displayable frame of a block. Walk all its laces, so a
    /// later EOS or access point is in effect for the next block too.
    pub(crate) fn shown(
        &mut self,
        input: &mut Input<'_>,
        block: &Block,
        packing: &Packing,
    ) -> io::Result<Option<i64>> {
        let mut first = None;
        for packet in block.packets() {
            let range = packet.payload.ranges().next().unwrap_or_default();
            if !self.inspect(input, range, packing)?.suppressed {
                first = first.or(packet.pts).or(block.pts);
            }
        }
        Ok(first)
    }

    /// A frame in a Matroska block or an MP4 sample occupies one range.
    /// Matroska can store the beginning of every frame just once in the track.
    /// Read only lengths, NAL headers and the first slice flag. The walk is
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
        let mut prefix = prefix;
        let mut at = frame.start;
        let mut found = Facts::default();
        let mut picture = false;
        while !prefix.is_empty() || at < frame.end {
            let mut head = [0u8; 7];
            let left = (frame.end - at).saturating_add(prefix.len() as u64);
            let take = usize::try_from(left.min(self.width as u64 + 3)).expect("at most seven");
            if take < self.width + 2 {
                found.sets = true;
                break;
            }
            let before = take.min(prefix.len());
            head[..before].copy_from_slice(&prefix[..before]);
            if take > before {
                head[before..take].copy_from_slice(input.get(at..at + (take - before) as u64)?);
            }
            let (length, header) = head.split_at(self.width);
            let len = length
                .iter()
                .fold(0_u64, |n, &byte| n * 256 + u64::from(byte));
            let next = len + self.width as u64;
            if len < 2 || next > left {
                found.sets = true;
                break;
            }

            // A malformed header must not make a copier claim all
            // parameter sets are in the sample description.
            found.sets |= matches!((header[0] >> 1) & 63, 32..=34);
            if let Ok(unit) = Unit::new(&header[..2])
                && unit.layer == 0
            {
                match unit.kind {
                    Kind::EndOfSequence | Kind::EndOfStream => self.access = Access::Start,
                    Kind::Slice(n) if !picture && len >= 3 && header[2] >= 128 => {
                        found.suppressed = self.access.picture(n);
                        picture = true;
                    }
                    _ => {}
                }
            }
            let skipped = next.min(prefix.len() as u64);
            prefix = &prefix[usize::try_from(skipped).expect("within prefix")..];
            at += next - skipped;
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
