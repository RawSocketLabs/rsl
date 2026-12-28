//! The two checksums of a frame (sections 9.1.8 and 9.3).

use core::ops::{BitXor, Shl, Shr};

/// One of the header, with 8 bits.
pub(crate) struct HeaderSum;

/// One of the whole frame, with 16 bits.
pub(crate) struct FrameSum;

/// What each of these bytes makes of a sum with `bits` bits, at the top of 16 bits.
const fn table(polynomial: u16) -> [u16; 256] {
    let mut table = [0; 256];
    let mut byte = 0;
    while byte < 256 {
        // The index is below 256.
        #[expect(clippy::cast_possible_truncation, reason = "the index is below 256")]
        let mut sum = (byte as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            let has_top = sum & 0x8000 != 0;
            sum <<= 1;
            if has_top {
                sum ^= polynomial;
            }
            bit += 1;
        }
        table[byte] = sum;
        byte += 1;
    }
    table
}

impl HeaderSum {
    /// x^8 + x^2 + x + 1, in the upper byte.
    const TABLE: [u16; 256] = table(0x0700);

    pub(crate) fn of(bytes: &[u8]) -> u8 {
        let sum = bytes.iter().fold(0_u16, |sum, &byte| {
            Self::TABLE[usize::from(sum.shr(8_u32).bitxor(u16::from(byte)))]
        });
        sum.to_be_bytes()[0]
    }
}

impl FrameSum {
    /// x^16 + x^15 + x^2 + 1.
    const TABLE: [u16; 256] = table(0x8005);

    pub(crate) fn of(bytes: &[u8]) -> u16 {
        bytes.iter().fold(0, |sum: u16, &byte| {
            let [high, _] = sum.to_be_bytes();
            sum.shl(8_u32)
                .bitxor(Self::TABLE[usize::from(high.bitxor(byte))])
        })
    }
}
