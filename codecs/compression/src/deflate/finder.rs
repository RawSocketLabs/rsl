//! Finds repetitions.

use alloc::vec;
use alloc::vec::Vec;
use core::iter;
use core::ops::{BitAnd, BitXor, Shr};

use super::WINDOW;

/// The shortest repetition.
pub(super) const SHORTEST: usize = 3;

/// The longest repetition.
pub(super) const LONGEST: usize = 258;

/// How many bits of a hash are used.
const HASH_BITS: u32 = 15;

/// How many earlier places are looked at for each repetition.
const TRIES: u32 = 128;

/// As [`TRIES`], if one of [`GOOD`] bytes is known already.
const FEW_TRIES: u32 = 32;

/// See [`FEW_TRIES`].
const GOOD: usize = 8;

/// A repetition of this length is taken without looking for a longer one.
const ENOUGH: usize = 128;

/// The shortest repetition is not worth it if it is further back than this: its distance takes as many bits as the
/// bytes.
const TOO_FAR: usize = 4096;

/// Where bytes are that are the same as those at some place.
#[derive(Clone, Copy, Debug)]
pub(super) struct Repetition {
    /// How many are the same.
    pub(super) length: usize,

    /// How far back they are.
    pub(super) distance: usize,
}

/// Remembers where each sequence of three bytes was.
///
/// Places are one more than an index into the bytes, so that 0 is none.
#[derive(Clone, Debug)]
pub(super) struct Finder {
    /// The last place for each hash.
    last: Vec<u32>,

    /// For each of the last [`WINDOW`] places, the one before it with the same hash.
    before: Vec<u32>,
}

impl Finder {
    /// One that knows no places.
    pub(super) fn new() -> Self {
        Self {
            last: vec![0; 1 << HASH_BITS],
            before: vec![0; WINDOW],
        }
    }

    /// Remembers a place, and returns the last one before it with the same hash. There have to be three bytes.
    #[inline]
    pub(super) fn add(&mut self, bytes: &[u8], at: usize) -> u32 {
        let Some(&[a, b, c]) = bytes.get(at..).and_then(<[u8]>::first_chunk) else {
            return 0;
        };
        let hash = u32::from_le_bytes([a, b, c, 0]).wrapping_mul(0x9e37_79b1);
        let hash = hash.shr(u32::BITS - HASH_BITS) as usize;
        let place = u32::try_from(at + 1).unwrap_or(0);
        let earlier = self.last[hash];
        self.before[at.bitand(WINDOW - 1)] = earlier;
        self.last[hash] = place;
        earlier
    }

    /// The longest repetition for the bytes at `at`, which must have more than `known` bytes. `first` is what
    /// [`Finder::add`] returned for `at`.
    #[inline]
    pub(super) fn find(
        &self,
        bytes: &[u8],
        at: usize,
        first: u32,
        known: usize,
    ) -> Option<Repetition> {
        let wanted = &bytes[at..bytes.len().min(at + LONGEST)];
        let mut longest = known.max(SHORTEST - 1);
        let mut found = None;
        let mut place = first as usize;
        let tries = if known >= GOOD { FEW_TRIES } else { TRIES };
        for _ in 0..tries {
            // The window's last place is left out, as `before` has the one of `at` there already.
            if place == 0 || at + 1 - place >= WINDOW || longest >= wanted.len() {
                break;
            }
            let from = place - 1;
            // Only if this byte is the same too can it be longer.
            if bytes[from + longest] == wanted[longest] {
                let length = same(&bytes[from..], wanted);
                if length > longest {
                    longest = length;
                    found = Some(Repetition {
                        length,
                        distance: at - from,
                    });
                    if length >= ENOUGH {
                        break;
                    }
                }
            }
            place = self.before[from.bitand(WINDOW - 1)] as usize;
        }
        found.filter(|found| found.length > SHORTEST || found.distance <= TOO_FAR)
    }

    /// Follows the bytes when the first `count` of them are dropped, which have to be a multiple of [`WINDOW`].
    pub(super) fn drop_first(&mut self, count: usize) {
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        for place in self.last.iter_mut().chain(&mut self.before) {
            *place = place.saturating_sub(count);
        }
    }
}

/// How many bytes are the same at the start of both.
#[inline]
fn same(left: &[u8], right: &[u8]) -> usize {
    let mut count = 0;
    while let (Some(one), Some(other)) = (
        left[count..].first_chunk::<8>(),
        right[count..].first_chunk::<8>(),
    ) {
        let differ = u64::from_le_bytes(*one).bitxor(u64::from_le_bytes(*other));
        if differ != 0 {
            return count + (differ.trailing_zeros() / 8) as usize;
        }
        count += 8;
    }
    let rest = iter::zip(&left[count..], &right[count..]);
    count + rest.take_while(|(one, other)| one == other).count()
}
