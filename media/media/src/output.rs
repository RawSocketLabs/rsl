//! What the bytes of a new file are, before it is written.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;

use media_isobmff::Plan as Mp4Plan;
use media_matroska::Plan as MatroskaPlan;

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
    new: usize,
    source: Range<u64>,
}

impl Output {
    fn new(new: Vec<u8>, pieces: Vec<Piece>) -> Self {
        let copied = pieces
            .iter()
            .map(|piece| piece.source.end - piece.source.start);
        let len = new.len() as u64 + copied.sum::<u64>();
        Self { new, pieces, len }
    }

    /// The new bytes and the ranges of the source in the order of the file. Some may be empty.
    pub(crate) fn parts(&self) -> impl Iterator<Item = (&[u8], Range<u64>)> {
        let mut rest = &self.new[..];
        self.pieces.iter().map(move |piece| {
            let (new, after) = rest.split_at(piece.new);
            rest = after;
            (new, piece.source.clone())
        })
    }

    /// Appends the bytes in `range` of the new file to `out`, given the source.
    pub(crate) fn read(
        &self,
        range: &Range<u64>,
        source: &mut File,
        out: &mut Vec<u8>,
    ) -> io::Result<()> {
        let mut at = 0;
        for (new, copied) in self.parts() {
            if at >= range.end {
                break;
            }
            // What of `range` is in the next `len` bytes, counted from there.
            let mut within = |len: u64| {
                let start = at;
                at += len;
                let clamp = |offset: u64| offset.clamp(start, at) - start;
                clamp(range.start)..clamp(range.end)
            };
            let part = within(new.len() as u64);
            let index = |offset| usize::try_from(offset).expect("it is in a slice");
            out.extend_from_slice(&new[index(part.start)..index(part.end)]);
            let part = within(copied.end - copied.start);
            if !part.is_empty() {
                source.seek(SeekFrom::Start(copied.start + part.start))?;
                let part = Read::by_ref(source).take(part.end - part.start);
                { part }.read_to_end(out)?;
            }
        }
        Ok(())
    }
}

impl From<Mp4Plan> for Output {
    fn from(plan: Mp4Plan) -> Self {
        let mut pieces: Vec<Piece> = Vec::new();
        let mut left = plan.bytes.len();
        for piece in plan.pieces {
            left -= piece.new;
            match pieces.last_mut() {
                Some(last) if piece.new == 0 && last.source.end == piece.range.start => {
                    last.source.end = piece.range.end;
                }
                _ => pieces.push(Piece {
                    new: piece.new,
                    source: piece.range,
                }),
            }
        }
        if left > 0 {
            pieces.push(Piece {
                new: left,
                source: 0..0,
            });
        }
        Self::new(plan.bytes, pieces)
    }
}

impl From<MatroskaPlan> for Output {
    fn from(plan: MatroskaPlan) -> Self {
        let pieces = plan.pieces.into_iter().map(|piece| Piece {
            new: piece.new,
            source: piece.source,
        });
        Self::new(plan.bytes, pieces.collect())
    }
}
