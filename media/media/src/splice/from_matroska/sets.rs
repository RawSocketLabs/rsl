//! Parameter sets of H.264 and H.265, without which a decoder can't start.
//!
//! The setup of a track has some, and frames may bring others. The name of an MP4 sample entry says whether they
//! do.

use std::io;
use std::ops::{BitAnd, BitOr, Range, RangeInclusive, Shr};

use crate::input::Input;

/// The setup of H.264 (ISO/IEC 14496-15, `AVCDecoderConfigurationRecord`).
pub(super) struct Avc<'a> {
    size_len: u8,

    /// All parameter sets, of both kinds.
    sets: Vec<&'a [u8]>,
}

/// The setup of H.265 (ISO/IEC 14496-15, `HEVCDecoderConfigurationRecord`).
pub(super) struct Hevc<'a> {
    setup: &'a [u8],

    /// Where each array starts, and the kind of the units in it, if it has any.
    arrays: Vec<(usize, Option<u8>)>,
}

/// Looks for parameter sets in the frames of a track.
pub(super) struct Search {
    is_h265: bool,

    /// Bytes that the size of each NAL unit takes.
    size_len: u8,

    /// Those that may be there without being worth a word, as they change nothing.
    known: Vec<Vec<u8>>,
}

/// What a NAL unit has.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unit {
    /// A parameter set.
    Set,

    /// A part of the picture. All parameter sets for it come before, but a frame of H.264 can have two fields, and
    /// there may be some between them.
    Picture,

    Other,
}

/// What `bytes` start with, whose size comes before it, and what follows that. `None` if it is cut short.
fn split_sized(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let (size, rest) = bytes.split_first_chunk()?;
    rest.split_at_checked(u16::from_be_bytes(*size).into())
}

impl<'a> Avc<'a> {
    /// `None` if it is something else or is cut short.
    pub(super) fn of(setup: &'a [u8]) -> Option<Self> {
        let (&[1, _, _, _, size_len, count], rest) = setup.split_first_chunk()? else {
            return None;
        };
        let mut sets = Vec::new();
        // Kind 15 is for the pictures of the other eye.
        let rest = Self::take(count.bitand(0x1F), &[7, 15], rest, &mut sets)?;
        let (&count, rest) = rest.split_first()?;
        Self::take(count, &[8], rest, &mut sets)?;
        Some(Self {
            size_len: size_len.bitand(0b11) + 1,
            sets,
        })
    }

    /// Moves so many sets of these kinds from the start of `from` into `sets`. Gives what follows, or `None` if
    /// there is something else.
    fn take(count: u8, kinds: &[u8], from: &'a [u8], sets: &mut Vec<&'a [u8]>) -> Option<&'a [u8]> {
        let mut rest = from;
        for _ in 0..count {
            let (set, after) = split_sized(rest)?;
            let kind = set.first()?.bitand(0x1F);
            kinds.contains(&kind).then(|| sets.push(set))?;
            rest = after;
        }
        Some(rest)
    }

    /// Whether a decoder can start with it, for which it needs a sequence and a picture parameter set. The frames
    /// may have them instead.
    pub(super) fn is_enough(&self) -> bool {
        let has = |kind: u8| self.sets.iter().any(|set| set[0].bitand(0x1F) == kind);
        has(7) && has(8)
    }

    /// Looks for sets that are not in the setup. Many programs repeat those that are.
    pub(super) fn search(&self) -> Search {
        Search {
            is_h265: false,
            size_len: self.size_len,
            known: self.sets.iter().map(|set| set.to_vec()).collect(),
        }
    }
}

impl<'a> Hevc<'a> {
    /// Bytes before the arrays of parameter sets.
    const FIXED: usize = 23;

    /// The kinds of NAL unit that are parameter sets: video, sequence and picture.
    const SETS: RangeInclusive<u8> = 32..=34;

    /// `None` if it is something else or is cut short.
    pub(super) fn of(setup: &'a [u8]) -> Option<Self> {
        let count = *setup.get(Self::FIXED - 1)?;
        let mut arrays = Vec::new();
        let mut rest = &setup[Self::FIXED..];
        for _ in 0..count {
            let start = setup.len() - rest.len();
            let (&[kind, high, low], units) = rest.split_first_chunk()?;
            let units_left = u16::from_be_bytes([high, low]);
            arrays.push((start, (units_left > 0).then_some(kind.bitand(0x3F))));
            rest = units;
            for _ in 0..units_left {
                rest = split_sized(rest)?.1;
            }
        }
        (setup[0] == 1).then_some(Self { setup, arrays })
    }

    /// Whether a decoder can start with it, for which it needs a sequence and a picture parameter set. The frames
    /// may have them instead.
    pub(super) fn is_enough(&self) -> bool {
        let has = |kind: u8| self.arrays.iter().any(|(_, found)| *found == Some(kind));
        has(33) && has(34)
    }

    /// Looks for any at all. A file must say if there are some.
    pub(super) fn search(&self) -> Search {
        Search {
            is_h265: true,
            size_len: self.setup[21].bitand(0b11) + 1,
            known: Vec::new(),
        }
    }

    /// The setup, saying whether frames may have parameter sets of their own. Programs often leave that open, or
    /// say that there are none when there are.
    pub(super) fn to_vec(&self, has_sets: bool) -> Vec<u8> {
        const NO_OTHERS: u8 = 0x80;
        let mut setup = self.setup.to_vec();
        for &(start, _) in &self.arrays {
            let kind = setup[start].bitand(0x3F);
            if Self::SETS.contains(&kind) {
                let others = if has_sets { 0 } else { NO_OTHERS };
                setup[start] = setup[start].bitand(!NO_OTHERS).bitor(others);
            }
        }
        setup
    }
}

impl Search {
    /// NAL units to look at in a frame. Real files have few before the picture.
    const MOST: usize = 64;

    /// Whether the frame at `frame` has parameter sets that are not known. If that can't be told, only H.265 is
    /// taken to have some: many players look for those of H.264 anyway, and fewer know the name that says so.
    /// Also return the type of the first base-layer HEVC slice, if identified.
    pub(super) fn inspect(
        &self,
        frame: Range<u64>,
        source: &mut Input<'_>,
    ) -> io::Result<(bool, Option<u8>)> {
        let mut at = frame.start;
        let mut has_sets = false;
        for _ in 0..Self::MOST {
            let start = at + u64::from(self.size_len);
            if start >= frame.end {
                return Ok((has_sets || (self.is_h265 && at != frame.end), None));
            }
            let bytes = source.get(at..start + 1)?;
            let (&first, size) = bytes.split_last().unwrap_or((&0, &[]));
            let size = size.iter();
            let size = size.fold(0_u64, |size, &byte| size * 256 + u64::from(byte));
            let end = start + size;
            match self.unit(first) {
                Unit::Picture if self.is_h265 => {
                    if end > frame.end || size < 3 {
                        return Ok((has_sets, None));
                    }
                    let header = source.get(start..start + 3)?;
                    return Ok((has_sets, Self::first_slice(header)));
                }
                Unit::Set if !self.is_known(start..end.min(frame.end), source)? => {
                    if !self.is_h265 {
                        return Ok((true, None));
                    }
                    has_sets = true;
                }
                _ => {}
            }
            at = end;
        }
        Ok((self.is_h265, None))
    }

    /// The first bit after the two-byte header marks the first slice segment.
    fn first_slice(header: &[u8]) -> Option<u8> {
        let unit = media_h265::Unit::new(header).ok()?;
        match unit.kind {
            media_h265::Kind::Slice(n) if unit.layer == 0 && *header.get(2)? >= 128 => Some(n),
            _ => None,
        }
    }

    fn is_known(&self, set: Range<u64>, source: &mut Input<'_>) -> io::Result<bool> {
        let len = set.end - set.start;
        if self.known.iter().all(|known| known.len() as u64 != len) {
            return Ok(false);
        }
        let set = source.get(set)?;
        Ok(self.known.iter().any(|known| known == set))
    }

    /// What the unit that starts with this byte has.
    fn unit(&self, first: u8) -> Unit {
        if self.is_h265 {
            match first.shr(1_u32).bitand(0x3F) {
                kind if Hevc::SETS.contains(&kind) => Unit::Set,
                0..=31 => Unit::Picture,
                _ => Unit::Other,
            }
        } else {
            match first.bitand(0x1F) {
                7 | 8 => Unit::Set,
                1..=5 => Unit::Picture,
                _ => Unit::Other,
            }
        }
    }
}
