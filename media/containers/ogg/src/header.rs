//! What a page starts with (RFC 3533 section 6).

pub(crate) mod writer;

use core::ops::{BitAnd, BitXor, Range, Shl, Shr};

/// The header of a page, with a table that says how long its packets are.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Header<'a> {
    /// What kind of page it is. Bits that have no meaning yet don't matter.
    kind: u8,

    /// `None` if no packet ends on it.
    pub(crate) position: Option<u64>,

    pub(crate) serial: u32,
    pub(crate) number: u32,

    /// Checksum of the page.
    sum: u32,

    /// How long each segment is. A packet goes on after one of 255 bytes.
    pub(crate) segments: &'a [u8],
}

/// The checksum of a page.
struct Sum;

/// A piece of a packet: where it is in its page, and whether the packet ends with it.
#[derive(Clone, Debug)]
pub(crate) struct Piece {
    pub(crate) range: Range<usize>,
    pub(crate) is_end: bool,
}

impl<'a> Header<'a> {
    /// What each page starts with.
    pub(crate) const MARKER: [u8; 4] = *b"OggS";

    /// Its size without the table.
    pub(crate) const SIZE: usize = 27;

    /// The most that it takes with the table.
    pub(crate) const MOST: usize = Self::SIZE + 255;

    /// Where the checksum is.
    const SUM: Range<usize> = 22..26;

    const GOES_ON: u8 = 1;
    const FIRST: u8 = 2;
    const LAST: u8 = 4;

    /// Reads one from the start of `bytes`, which have [`MOST`](Self::MOST) unless the file ends before. `None` if
    /// it is none, or not whole.
    pub(crate) fn read(bytes: &'a [u8]) -> Option<Self> {
        let (fixed, table) = bytes.split_first_chunk::<{ Header::SIZE }>()?;
        let (marker, fixed) = fixed.split_first_chunk()?;
        let (&[version, kind], fixed) = fixed.split_first_chunk()?;
        let (position, fixed) = fixed.split_first_chunk()?;
        let (words, count) = fixed.as_chunks::<4>();
        let &[serial, number, sum] = words else {
            return None;
        };
        if *marker != Self::MARKER || version != 0 {
            return None;
        }
        let position = u64::from_le_bytes(*position);
        Some(Self {
            kind,
            position: (position != u64::MAX).then_some(position),
            serial: u32::from_le_bytes(serial),
            number: u32::from_le_bytes(number),
            sum: u32::from_le_bytes(sum),
            segments: table.get(..usize::from(*count.first()?))?,
        })
    }

    /// Whether one starts at the start of `bytes` and goes on after them.
    pub(crate) fn is_cut(bytes: &[u8]) -> bool {
        bytes.starts_with(&Self::MARKER)
            && bytes.get(Self::SIZE - 1).is_none_or(|&segments| {
                bytes[Self::MARKER.len()] == 0 && bytes.len() < Self::SIZE + usize::from(segments)
            })
    }

    /// Its first packet started on the page before.
    pub(crate) fn goes_on(&self) -> bool {
        self.kind.bitand(Self::GOES_ON) != 0
    }

    /// It is the first page of its stream.
    pub(crate) fn is_first(&self) -> bool {
        self.kind.bitand(Self::FIRST) != 0
    }

    /// It is the last page of its stream.
    pub(crate) fn is_last(&self) -> bool {
        self.kind.bitand(Self::LAST) != 0
    }

    /// The size of the header and the table.
    pub(crate) const fn size(&self) -> usize {
        Self::SIZE + self.segments.len()
    }

    /// The size of the page.
    pub(crate) fn page_size(&self) -> usize {
        let body: usize = self.segments.iter().copied().map(usize::from).sum();
        self.size() + body
    }

    /// Fill the checksum of a synthetic page whose checksum field is zero.
    #[cfg(test)]
    pub(super) fn sign(page: &mut [u8]) {
        let sum = Sum::add(0, page);
        page[Self::SUM].copy_from_slice(&sum.to_le_bytes());
    }

    /// Whether `page`, which is all of it, has the checksum that this says.
    pub(crate) fn fits(&self, page: &[u8]) -> bool {
        let sum = Sum::add(0, &page[..Self::SUM.start]);
        // It counts as zero itself.
        let sum = Sum::add(sum, &[0; 4]);
        Sum::add(sum, &page[Self::SUM.end..]) == self.sum
    }

    /// The pieces of packets on the page, in order. One that ends the page can go on in the next.
    pub(crate) fn pieces(&self) -> impl Iterator<Item = Piece> + use<'a> {
        let segments = self.segments;
        let mut at = self.size();
        let packets = segments.split_inclusive(|&size| size < u8::MAX);
        packets.map(move |sizes| {
            let size: usize = sizes.iter().copied().map(usize::from).sum();
            let start = at;
            at += size;
            Piece {
                range: start..at,
                is_end: sizes.last() < Some(&u8::MAX),
            }
        })
    }
}

impl Sum {
    /// x^32 + x^26 + x^23 + x^22 + x^16 + x^12 + x^11 + x^10 + x^8 + x^7 + x^5 + x^4 + x^2 + x + 1, highest bit first.
    const POLYNOMIAL: u32 = 0x04C1_1DB7;

    /// What each byte does to it, and how that looks after up to seven more.
    const TABLES: [[u32; 256]; 8] = Self::tables();

    const fn tables() -> [[u32; 256]; 8] {
        let mut tables = [[0; 256]; 8];
        let mut byte = 0;
        while byte < 256 {
            #[expect(clippy::cast_possible_truncation, reason = "the index is below 256")]
            let mut sum = (byte as u32) << 24;
            let mut later = 0;
            while later < 8 {
                let mut bit = 0;
                while bit < 8 {
                    let has_top = sum >> 31 != 0;
                    sum <<= 1;
                    if has_top {
                        sum ^= Self::POLYNOMIAL;
                    }
                    bit += 1;
                }
                tables[later][byte] = sum;
                later += 1;
            }
            byte += 1;
        }
        tables
    }

    /// The sum of what `sum` is the sum of and `bytes` after that.
    fn add(sum: u32, bytes: &[u8]) -> u32 {
        let (eights, rest) = bytes.as_chunks::<8>();
        let sum = eights.iter().fold(sum, |sum, eight| {
            // The sum goes into the first four, and each then counts for as much as there is after it.
            let [first, last] = [0, 4].map(|at| [0, 1, 2, 3].map(|place| eight[at + place]));
            let first = u32::from_be_bytes(first).bitxor(sum).to_be_bytes();
            let tables = Self::TABLES.iter().rev();
            let parts = tables.zip(first.into_iter().chain(last));
            parts.fold(0, |sum, (table, byte)| sum.bitxor(table[usize::from(byte)]))
        });
        rest.iter().fold(sum, |sum, &byte| {
            let top = sum.shr(24_u32).bitxor(u32::from(byte));
            sum.shl(8_u32).bitxor(Self::TABLES[0][top as usize])
        })
    }
}
