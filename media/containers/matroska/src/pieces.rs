//! Output that is part new bytes and part bytes of the file being copied.

use alloc::vec::Vec;
use core::ops::Range;

use crate::encode::Elements;

/// Some new bytes, and what to copy after them.
#[derive(Clone, Debug)]
pub(crate) struct Piece {
    /// How many of the new bytes come first.
    new: usize,

    /// Where the bytes that follow them are in the file being copied. It may be empty.
    source: Range<u64>,
}

/// New bytes and ranges of a source, in the order they have in the output.
#[derive(Clone, Debug, Default)]
pub(crate) struct Mix {
    /// All new bytes. Whatever is added goes after the last range.
    pub(crate) new: Elements,

    pieces: Vec<Piece>,

    /// How many of the new bytes come before the end of the last range.
    placed: usize,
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
    }

    /// Forgets everything, but keeps the memory.
    pub(crate) fn clear(&mut self) {
        self.new.clear();
        self.pieces.clear();
        self.placed = 0;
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
}
