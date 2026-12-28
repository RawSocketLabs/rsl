//! Output that is part new bytes and part bytes of the file being copied.

use alloc::vec::Vec;
use core::mem;
use core::ops::Range;

use crate::encode::Elements;

/// Some new bytes, and what to copy after them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    /// How many of the new bytes come first.
    pub new: usize,

    /// Where the bytes that follow them are in the file being copied. It may be empty.
    pub source: Range<u64>,
}

/// New bytes and ranges of a source, in the order they have in the output.
#[derive(Clone, Debug, Default)]
pub(crate) struct Mix {
    /// All new bytes. Whatever is added goes after the last range.
    pub(crate) new: Elements,

    pieces: Vec<Piece>,

    /// How many of the new bytes come before the end of the last range.
    placed: usize,

    /// Length of all ranges together.
    copied: u64,
}

impl Mix {
    /// Puts bytes of the source next.
    pub(crate) fn source(&mut self, range: &Range<u64>) {
        let new = self.new.len() - self.placed;
        if range.is_empty() {
            return;
        }
        match self.pieces.last_mut() {
            Some(last) if new == 0 && last.source.end == range.start => last.source.end = range.end,
            _ => self.pieces.push(Piece {
                new,
                source: range.clone(),
            }),
        }
        self.placed = self.new.len();
        self.copied += range.end - range.start;
    }

    /// Puts everything in `other` next.
    pub(crate) fn append(&mut self, other: &Self) {
        let mut rest = other.new.as_slice();
        for piece in &other.pieces {
            let (new, after) = rest.split_at(piece.new);
            self.new.raw(new);
            self.source(&piece.source);
            rest = after;
        }
        self.new.raw(rest);
    }

    /// Length of the output so far.
    pub(crate) const fn len(&self) -> u64 {
        self.new.len() as u64 + self.copied
    }

    /// About how much memory it takes.
    pub(crate) const fn held(&self) -> usize {
        self.new.len() + self.pieces.len() * mem::size_of::<Piece>()
    }

    /// Forgets everything, but keeps the memory.
    pub(crate) fn clear(&mut self) {
        self.new.clear();
        self.pieces.clear();
        self.placed = 0;
        self.copied = 0;
    }

    /// Writes it to `out`, given the `bytes` that start `at` bytes into the source. All ranges must be in
    /// them.
    pub(crate) fn resolve(&self, bytes: &[u8], at: u64, out: &mut Elements) {
        let place = |offset: u64| usize::try_from(offset - at).expect("the range is in the bytes");
        let mut rest = self.new.as_slice();
        for piece in &self.pieces {
            let (new, after) = rest.split_at(piece.new);
            out.raw(new);
            out.raw(&bytes[place(piece.source.start)..place(piece.source.end)]);
            rest = after;
        }
        out.raw(rest);
    }

    /// The new bytes, and the pieces that make up all of the output.
    pub(crate) fn into_parts(mut self) -> (Vec<u8>, Vec<Piece>) {
        let new = self.new.len() - self.placed;
        if new > 0 {
            let source = self.pieces.last().map_or(0, |last| last.source.end);
            self.pieces.push(Piece {
                new,
                source: source..source,
            });
        }
        (self.new.into_bytes(), self.pieces)
    }
}
