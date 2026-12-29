//! The chunks that a file is made of: section 5.3.

use alloc::vec::Vec;
use core::ops::{BitXor, Not, Shr};

/// What every file starts with: section 5.2.
pub(crate) const SIGNATURE: [u8; 8] = *b"\x89PNG\r\n\x1a\n";

/// The checksum of each byte if it is followed by as many zeros as the number of the table: section 5.5 and annex D.
const TABLES: [[u32; 256]; 8] = tables();

/// A chunk that is not complete yet, at the end of what is written.
#[derive(Debug)]
pub(crate) struct Chunk {
    /// Where it starts.
    start: usize,
}

impl Chunk {
    /// How many bytes come before the data: the length and the type.
    const HEAD: usize = 8;

    /// Starts one of this type. What is appended to `output` from here on is its data.
    pub(crate) fn start(kind: [u8; 4], output: &mut Vec<u8>) -> Self {
        let start = output.len();
        // The length is not known yet.
        output.extend_from_slice(&[0; 4]);
        output.extend_from_slice(&kind);
        Self { start }
    }

    /// Writes a whole one.
    pub(crate) fn write(kind: [u8; 4], data: &[u8], output: &mut Vec<u8>) {
        let chunk = Self::start(kind, output);
        output.extend_from_slice(data);
        chunk.end(output);
    }

    /// How long its data is so far.
    pub(crate) const fn len(&self, output: &[u8]) -> usize {
        output.len() - self.start - Self::HEAD
    }

    /// Ends it. The data must have less than 2 GiB: section 7.1.
    pub(crate) fn end(self, output: &mut Vec<u8>) {
        let length = u32::try_from(self.len(output)).expect("invariant: less than 2 GiB");
        let (length_field, checked) = output[self.start..].split_at_mut(4);
        length_field.copy_from_slice(&length.to_be_bytes());
        let sum = checksum(checked);
        output.extend_from_slice(&sum.to_be_bytes());
    }
}

/// The CRC-32 of these bytes.
pub(crate) fn checksum(bytes: &[u8]) -> u32 {
    let (parts, rest) = bytes.as_chunks::<8>();
    // Eight bytes at once are several times faster than one by one.
    let sum = parts.iter().fold(u32::MAX, |sum, part| {
        let part = u64::from_le_bytes(*part).bitxor(u64::from(sum));
        let sums = TABLES.iter().rev().zip(part.to_le_bytes());
        sums.fold(0, |sum, (table, byte)| sum.bitxor(table[usize::from(byte)]))
    });
    let sum = rest.iter().fold(sum, |sum, &byte| {
        let [low, ..] = sum.to_le_bytes();
        TABLES[0][usize::from(low.bitxor(byte))].bitxor(sum.shr(8_u32))
    });
    sum.not()
}

/// Makes [`TABLES`].
const fn tables() -> [[u32; 256]; 8] {
    let mut tables = [[0; 256]; 8];
    let mut byte = 0_u32;
    while byte < 256 {
        let mut sum = byte;
        let mut table = 0;
        while table < tables.len() {
            let mut bit = 0;
            while bit < 8 {
                sum = if sum & 1 == 1 {
                    0xedb8_8320 ^ (sum >> 1)
                } else {
                    sum >> 1
                };
                bit += 1;
            }
            tables[table][byte as usize] = sum;
            table += 1;
        }
        byte += 1;
    }
    tables
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The usual check value of this checksum, and the one that ends every PNG file.
    #[test]
    fn known_checksums() {
        assert_eq!(checksum(b"123456789"), 0xcbf4_3926);
        // Long enough for several groups of eight bytes. The number is from Python's zlib.
        assert_eq!(
            checksum(b"The quick brown fox jumps over the lazy dog"),
            0x414f_a339
        );
        let mut output = Vec::new();
        Chunk::write(*b"IEND", &[], &mut output);
        assert_eq!(output, b"\0\0\0\0IEND\xae\x42\x60\x82");
    }
}
