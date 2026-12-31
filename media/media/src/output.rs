//! What the bytes of a new file are, before it is written.

use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;

use media_isobmff::Plan as Mp4Plan;
use media_matroska::Plan as MatroskaPlan;

use crate::origin::Reading;

/// A new file: some bytes of its own, and what to copy from the source between them.
#[derive(Clone, Debug)]
pub(crate) struct Output {
    /// All bytes that do not come from the source, one after the other.
    new: Vec<u8>,

    /// The file in order.
    pieces: Vec<Piece>,

    /// Size of the file.
    pub(crate) len: u64,
}

/// The next few of the new bytes, and what of the source follows them.
#[derive(Clone, Debug)]
struct Piece {
    /// Offset in the new file.
    at: u64,

    /// Where its new bytes are in those of all pieces.
    new: Range<usize>,

    source: Range<u64>,
}

impl Output {
    /// The entire prepared file, already in output order.
    pub(crate) fn contiguous(len: u64) -> Self {
        Self::new(Vec::new(), std::iter::once((0, 0..len)))
    }

    /// Joins pieces, each with how many of the `new` bytes are in it and what of the source is.
    fn new(new: Vec<u8>, parts: impl Iterator<Item = (usize, Range<u64>)>) -> Self {
        let (mut len, mut used) = (0, 0);
        let mut pieces: Vec<Piece> = Vec::new();
        for (count, source) in parts {
            let copied = source.end - source.start;
            match pieces.last_mut() {
                Some(last) if count == 0 && last.source.end == source.start => {
                    last.source.end = source.end;
                }
                _ => pieces.push(Piece {
                    at: len,
                    new: used..used + count,
                    source,
                }),
            }
            used += count;
            len += count as u64 + copied;
        }
        Self { new, pieces, len }
    }

    /// The new bytes and the ranges of the source in the order of the file. Some may be empty.
    pub(crate) fn parts(&self) -> impl Iterator<Item = (&[u8], Range<u64>)> {
        let parts = self.pieces.iter();
        parts.map(|piece| (&self.new[piece.new.clone()], piece.source.clone()))
    }

    /// Appends the bytes in `range` of the new file to `out`, given the source.
    pub(crate) fn read(
        &self,
        range: &Range<u64>,
        source: &mut Reading,
        out: &mut Vec<u8>,
    ) -> io::Result<()> {
        let first = self.pieces.partition_point(|piece| piece.at <= range.start);
        let pieces = self.pieces[first.saturating_sub(1)..].iter();
        for piece in pieces.take_while(|piece| piece.at < range.end) {
            let mut at = piece.at;
            // What of `range` is in the next `len` bytes, counted from there.
            let mut within = |len: u64| {
                let start = at;
                at += len;
                let clamp = |offset: u64| offset.clamp(start, at) - start;
                clamp(range.start)..clamp(range.end)
            };
            let new = &self.new[piece.new.clone()];
            let part = within(new.len() as u64);
            let index = |offset| usize::try_from(offset).expect("it is in a slice");
            out.extend_from_slice(&new[index(part.start)..index(part.end)]);
            let part = within(piece.source.end - piece.source.start);
            if !part.is_empty() {
                source.seek(SeekFrom::Start(piece.source.start + part.start))?;
                let part = Read::by_ref(source).take(part.end - part.start);
                { part }.read_to_end(out)?;
            }
        }
        Ok(())
    }
}

impl From<Mp4Plan> for Output {
    fn from(plan: Mp4Plan) -> Self {
        let used: usize = plan.pieces.iter().map(|piece| piece.new).sum();
        let left = plan.bytes.len() - used;
        let parts = plan.pieces.into_iter();
        let parts = parts.map(|piece| (piece.new, piece.range));
        Self::new(plan.bytes, parts.chain((left > 0).then_some((left, 0..0))))
    }
}

impl From<MatroskaPlan> for Output {
    fn from(plan: MatroskaPlan) -> Self {
        let parts = plan.pieces.into_iter();
        Self::new(plan.bytes, parts.map(|piece| (piece.new, piece.source)))
    }
}
