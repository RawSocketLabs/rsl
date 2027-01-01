//! Decodes the data of a scan (sections E.2.3, E.2.4 and F.2).

use alloc::vec::Vec;
use core::ops::BitAnd;

use media_picture::Frame;

use super::Error;
use super::bits::{Bits, Damaged};
use super::codes::Codes;
use super::header::{Band, Part, Parts};
use super::segments::{LAST_RESTART, RESTART, find_marker};
use crate::transform;

/// This many bytes may be left over before a marker without anything being wrong. The standard has none, but some cameras
/// leave a few.
const STRAY: usize = 4;

/// The tables of an image.
#[derive(Clone, Copy, Debug)]
pub(super) struct Tables<'a> {
    /// How large the steps of the numbers are, in the order of the file.
    pub(super) steps: &'a [Option<[u16; 64]>; 4],

    /// The codes for the first number of each block and for the others.
    pub(super) codes: &'a [[Option<Codes>; 4]; 2],
}

/// What is needed to decode a scan.
#[derive(Clone, Debug)]
pub(super) struct Scan<'a> {
    /// How many units there are in a row.
    across: usize,

    /// How many there are in all.
    count: usize,

    /// The planes in it.
    pub(super) planes: Vec<Plane<'a>>,
}

/// One of its planes.
#[derive(Clone, Debug)]
pub(super) struct Plane<'a> {
    /// Which one it is, and which blocks are in a unit.
    pub(super) part: Part,

    /// Which of its numbers are in the scan.
    pub(super) band: Band,

    /// How large the steps of its numbers are.
    pub(super) steps: &'a [u16; 64],

    /// Its codes for the first number of each block and for the others.
    pub(super) codes: [&'a Codes; 2],

    /// The first number of the last block.
    pub(super) last: i32,

    /// How many of the next blocks have no more numbers.
    pub(super) empty: u32,
}

/// What the blocks of a scan are decoded into.
pub(super) trait Target {
    /// Decodes the blocks that a plane has in the unit at this place, which is from the left and from the top.
    fn unit(
        &mut self,
        plane: &mut Plane<'_>,
        unit: (usize, usize),
        bits: &mut Bits<'_>,
    ) -> Result<(), Damaged>;
}

/// What came out of a scan.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Outcome {
    /// Whether any block was decoded.
    pub(super) has_blocks: bool,

    /// Whether something is wrong with it.
    pub(super) is_damaged: bool,
}

impl<'a> Scan<'a> {
    /// A scan of these planes. All tables that they need have to be there.
    pub(super) fn new(parts: &Parts, tables: Tables<'a>) -> Result<Self, Error> {
        let mut planes = Vec::new();
        for &part in &parts.planes {
            let steps = tables.steps[part.steps].as_ref();
            let [first, others] = [0, 1].map(|kind| {
                let own = &tables.codes[kind];
                part.codes[kind].map_or(Some(Codes::NONE), |number| own[number].as_ref())
            });
            let codes = first.zip(others).ok_or(Error::Missing("Huffman table"))?;
            planes.push(Plane {
                part,
                band: parts.band,
                steps: steps.ok_or(Error::Missing("quantization table"))?,
                codes: codes.into(),
                last: 0,
                empty: 0,
            });
        }
        Ok(Self {
            across: parts.across,
            count: parts.across * parts.down,
            planes,
        })
    }

    /// Decodes the data that `rest` starts with. What is left is the marker after it.
    ///
    /// With an `interval` other than 0, there is a marker after that many units. The next one is then where decoding goes
    /// on after something that is wrong. Its number says whether others are missing, unless that can't be.
    pub(super) fn decode(
        mut self,
        interval: u16,
        rest: &mut &[u8],
        target: &mut impl Target,
    ) -> Outcome {
        let mut outcome = Outcome::default();
        let size = if interval == 0 {
            self.count
        } else {
            interval.into()
        };
        let mut start = 0;
        let mut number = 0;
        while start < self.count {
            let end = self.count.min(start + size);
            let mut bits = Bits::new(rest);
            for plane in &mut self.planes {
                plane.last = 0;
                plane.empty = 0;
            }
            for unit in start..end {
                if self.unit(unit, &mut bits, target).is_err() {
                    outcome.is_damaged = true;
                    break;
                }
                outcome.has_blocks = true;
            }
            // Blocks without more numbers can't go on after a marker (section G.1.2.2).
            outcome.is_damaged |= self.planes.iter().any(|plane| plane.empty > 0);
            start = end;

            let (after, unread) = bits.end();
            let marker = next_marker(after);
            outcome.is_damaged |= unread + marker.before > STRAY;
            *rest = marker.rest;
            let Some(found) = marker.number() else {
                break;
            };
            if interval == 0 || start >= self.count {
                // One at the end does nothing, but there can't be more data.
                let following = next_marker(marker.after);
                outcome.is_damaged |= following.before > STRAY || following.number().is_some();
                *rest = following.rest;
                break;
            }
            *rest = marker.after;
            // They are numbered from 0 to 7, again and again.
            let mut ahead = found.wrapping_sub(number).bitand(7);
            if ahead > 0 {
                outcome.is_damaged = true;
                // If the one after it is that which comes after the expected one, only the number is wrong. It also is if
                // nothing would be left to come.
                let following = next_marker(marker.after).number();
                let is_expected = following == Some(number.wrapping_add(1).bitand(7));
                if is_expected || start + usize::from(ahead) * size >= self.count {
                    ahead = 0;
                }
            }
            start += usize::from(ahead) * size;
            number = number.wrapping_add(ahead).wrapping_add(1);
        }
        outcome.is_damaged |= start < self.count;
        outcome
    }

    /// Decodes the blocks of a unit.
    #[inline]
    fn unit(
        &mut self,
        unit: usize,
        bits: &mut Bits<'_>,
        target: &mut impl Target,
    ) -> Result<(), Damaged> {
        let (x, y) = (unit % self.across, unit / self.across);
        for plane in &mut self.planes {
            target.unit(plane, (x, y), bits)?;
        }
        Ok(())
    }
}

impl Target for Frame<u8> {
    #[inline]
    fn unit(
        &mut self,
        plane: &mut Plane<'_>,
        unit: (usize, usize),
        bits: &mut Bits<'_>,
    ) -> Result<(), Damaged> {
        let stored = self.stored_mut(plane.part.plane);
        let stride = stored.stride();
        let samples = stored.into_samples();
        for (left, top) in plane.part.places(unit) {
            let mut block = [0; 64];
            let has_others = bits.block(plane.codes, plane.steps, &mut plane.last, &mut block)?;
            let start = 8 * (top * stride + left);
            show(&block, has_others, &mut samples[start..], stride);
        }
        Ok(())
    }
}

/// Makes the samples of a block, which go to the start of `samples`. If it has no others than the first number, all are
/// the same.
#[inline]
pub(super) fn show(block: &[i16; 64], has_others: bool, samples: &mut [u8], stride: usize) {
    let rows = if has_others {
        transform::inverse(block)
    } else {
        [[transform::flat(block[0]); 8]; 8]
    };
    for (to, row) in samples.chunks_mut(stride).zip(&rows) {
        to[..8].copy_from_slice(row);
    }
}

/// Where the data goes on, or what comes after it.
struct Marker<'a> {
    /// The second byte of the next marker, if there is one.
    kind: Option<u8>,

    /// How many bytes come before it.
    before: usize,

    /// It and all that follows it.
    rest: &'a [u8],

    /// What follows it.
    after: &'a [u8],
}

impl Marker<'_> {
    /// Its number, from 0 to 7, if it is one that comes between two parts of the data.
    fn number(&self) -> Option<u8> {
        self.kind
            .filter(|kind| (RESTART..=LAST_RESTART).contains(kind))
            .map(|kind| kind - RESTART)
    }
}

/// The next marker that can come after the data of a scan. Others are only there because of damage.
fn next_marker(data: &[u8]) -> Marker<'_> {
    let mut after = data;
    while let Some((kind, before, next)) = find_marker(after) {
        let before = data.len() - after.len() + before;
        after = next;
        let can_come = matches!(
            kind,
            RESTART..=LAST_RESTART | 0xC4 | 0xD8..=0xDD | 0xE0..=0xEF | 0xFE
        );
        if can_come {
            return Marker {
                kind: Some(kind),
                before,
                rest: &data[before..],
                after,
            };
        }
    }
    Marker {
        kind: None,
        before: data.len(),
        rest: &[],
        after: &[],
    }
}
