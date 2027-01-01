//! Codes with as many bits as each of them needs (section 9.2).

use core::ops::{Shl, Shr};

/// Which number each code stands for.
pub(crate) struct Codes {
    /// How many bits a code has, or 0 if there is none, and what it stands for. No code has more than three bits after
    /// its first 1, so the place is made of the number of zeros before that, up to 15, and these three bits.
    codes: [(u8, u8); 128],
}

impl Codes {
    /// `codes` are as the standard prints them, the one for 0 first. Those that are empty don't exist.
    const fn new(codes: &[&str]) -> Self {
        let mut all = [(0, 0); 128];
        let mut value = 0;
        while value < codes.len() {
            let mut code = codes[value].as_bytes();
            // The length, the zeros at the start, and what comes from the first 1 on.
            let (mut length, mut zeros, mut rest) = (0, 0, 0);
            while let [bit, after @ ..] = code {
                code = after;
                match *bit {
                    b' ' => continue,
                    b'1' => rest = rest * 2 + 1,
                    _ if rest == 0 => zeros += 1,
                    _ => rest *= 2,
                }
                length += 1;
            }
            // Whatever follows, it is this code: any bits after it, and any number of zeros if it has only those.
            let (mut place, end) = if rest == 0 {
                (zeros * 8, if length == 0 { 0 } else { 128 })
            } else {
                let mut step = 8;
                while rest >= 2 * 8 / step {
                    step /= 2;
                }
                let place = zeros * 8 + (rest * step) % 8;
                (place, place + step)
            };
            while place < end {
                assert!(all[place].0 == 0, "two codes start alike");
                #[expect(clippy::cast_possible_truncation, reason = "no table has 256 codes")]
                let number = value as u8;
                all[place] = (length, number);
                place += 1;
            }
            value += 1;
        }
        Self { codes: all }
    }

    /// Tables for one number of levels after the other.
    const fn each<const N: usize>(tables: &[&[&str]; N]) -> [Self; N] {
        let mut all = [const { Self::new(&[]) }; N];
        let mut index = 0;
        while index < N {
            all[index] = Self::new(tables[index]);
            index += 1;
        }
        all
    }

    /// How many bits the code has that comes first in `bits`, and what it stands for. 0 bits if there is no such code.
    pub(crate) fn first(&self, bits: u64) -> (u8, u8) {
        let zeros = bits.leading_zeros().min(15);
        let after = bits.shl(zeros + 1).shr(61_u32).to_le_bytes()[0];
        self.codes[zeros as usize * 8 + usize::from(after)]
    }
}

/// How many levels a block has, and how many of the last ones are 1 or -1, by how many the blocks next to it have:
/// fewer than 2, 4 or 8. A number is made of four times the first and the second.
pub(crate) static COUNTS: [Codes; 3] = [Codes::new(&FEW), Codes::new(&SOME), Codes::new(&MANY)];

/// The same for the DC levels of color in 4:2:0.
pub(crate) static DC_FOUR_COUNTS: Codes = Codes::new(&DC_FOUR);

/// The same for the DC levels of color in 4:2:2.
pub(crate) static DC_EIGHT_COUNTS: Codes = Codes::new(&DC_EIGHT);

/// How many zeros come before the last level of a block, by how many levels there are, from 1 on.
pub(crate) static ZEROS: [Codes; 15] = Codes::each(&ZERO_CODES);

/// The same for the DC levels of color in 4:2:0.
pub(crate) static DC_FOUR_ZEROS: [Codes; 3] = Codes::each(&DC_FOUR_ZERO_CODES);

/// The same for the DC levels of color in 4:2:2.
pub(crate) static DC_EIGHT_ZEROS: [Codes; 7] = Codes::each(&DC_EIGHT_ZERO_CODES);

/// How many zeros come right before a level, by how many are left, from 1 to 7 or more.
pub(crate) static RUNS: [Codes; 7] = Codes::each(&RUN_CODES);

/// Table 9-5, `0 <= nC < 2`. Row n has the codes for n levels, of which 0 to 3 are trailing ones.
pub(crate) const FEW: [&str; 68] = [
    "1",
    "",
    "",
    "", //
    "0001 01",
    "01",
    "",
    "", //
    "0000 0111",
    "0001 00",
    "001",
    "", //
    "0000 0011 1",
    "0000 0110",
    "0000 101",
    "0001 1", //
    "0000 0001 11",
    "0000 0011 0",
    "0000 0101",
    "0000 11", //
    "0000 0000 111",
    "0000 0001 10",
    "0000 0010 1",
    "0000 100", //
    "0000 0000 0111 1",
    "0000 0000 110",
    "0000 0001 01",
    "0000 0100", //
    "0000 0000 0101 1",
    "0000 0000 0111 0",
    "0000 0000 101",
    "0000 0010 0", //
    "0000 0000 0100 0",
    "0000 0000 0101 0",
    "0000 0000 0110 1",
    "0000 0001 00", //
    "0000 0000 0011 11",
    "0000 0000 0011 10",
    "0000 0000 0100 1",
    "0000 0000 100", //
    "0000 0000 0010 11",
    "0000 0000 0010 10",
    "0000 0000 0011 01",
    "0000 0000 0110 0", //
    "0000 0000 0001 111",
    "0000 0000 0001 110",
    "0000 0000 0010 01",
    "0000 0000 0011 00", //
    "0000 0000 0001 011",
    "0000 0000 0001 010",
    "0000 0000 0001 101",
    "0000 0000 0010 00", //
    "0000 0000 0000 1111",
    "0000 0000 0000 001",
    "0000 0000 0001 001",
    "0000 0000 0001 100", //
    "0000 0000 0000 1011",
    "0000 0000 0000 1110",
    "0000 0000 0000 1101",
    "0000 0000 0001 000", //
    "0000 0000 0000 0111",
    "0000 0000 0000 1010",
    "0000 0000 0000 1001",
    "0000 0000 0000 1100", //
    "0000 0000 0000 0100",
    "0000 0000 0000 0110",
    "0000 0000 0000 0101",
    "0000 0000 0000 1000", //
];

/// Table 9-5, `2 <= nC < 4`. Row n has the codes for n levels, of which 0 to 3 are trailing ones.
pub(crate) const SOME: [&str; 68] = [
    "11",
    "",
    "",
    "", //
    "0010 11",
    "10",
    "",
    "", //
    "0001 11",
    "0011 1",
    "011",
    "", //
    "0000 111",
    "0010 10",
    "0010 01",
    "0101", //
    "0000 0111",
    "0001 10",
    "0001 01",
    "0100", //
    "0000 0100",
    "0000 110",
    "0000 101",
    "0011 0", //
    "0000 0011 1",
    "0000 0110",
    "0000 0101",
    "0010 00", //
    "0000 0001 111",
    "0000 0011 0",
    "0000 0010 1",
    "0001 00", //
    "0000 0001 011",
    "0000 0001 110",
    "0000 0001 101",
    "0000 100", //
    "0000 0000 1111",
    "0000 0001 010",
    "0000 0001 001",
    "0000 0010 0", //
    "0000 0000 1011",
    "0000 0000 1110",
    "0000 0000 1101",
    "0000 0001 100", //
    "0000 0000 1000",
    "0000 0000 1010",
    "0000 0000 1001",
    "0000 0001 000", //
    "0000 0000 0111 1",
    "0000 0000 0111 0",
    "0000 0000 0110 1",
    "0000 0000 1100", //
    "0000 0000 0101 1",
    "0000 0000 0101 0",
    "0000 0000 0100 1",
    "0000 0000 0110 0", //
    "0000 0000 0011 1",
    "0000 0000 0010 11",
    "0000 0000 0011 0",
    "0000 0000 0100 0", //
    "0000 0000 0010 01",
    "0000 0000 0010 00",
    "0000 0000 0010 10",
    "0000 0000 0000 1", //
    "0000 0000 0001 11",
    "0000 0000 0001 10",
    "0000 0000 0001 01",
    "0000 0000 0001 00", //
];

/// Table 9-5, `4 <= nC < 8`. Row n has the codes for n levels, of which 0 to 3 are trailing ones.
pub(crate) const MANY: [&str; 68] = [
    "1111",
    "",
    "",
    "", //
    "0011 11",
    "1110",
    "",
    "", //
    "0010 11",
    "0111 1",
    "1101",
    "", //
    "0010 00",
    "0110 0",
    "0111 0",
    "1100", //
    "0001 111",
    "0101 0",
    "0101 1",
    "1011", //
    "0001 011",
    "0100 0",
    "0100 1",
    "1010", //
    "0001 001",
    "0011 10",
    "0011 01",
    "1001", //
    "0001 000",
    "0010 10",
    "0010 01",
    "1000", //
    "0000 1111",
    "0001 110",
    "0001 101",
    "0110 1", //
    "0000 1011",
    "0000 1110",
    "0001 010",
    "0011 00", //
    "0000 0111 1",
    "0000 1010",
    "0000 1101",
    "0001 100", //
    "0000 0101 1",
    "0000 0111 0",
    "0000 1001",
    "0000 1100", //
    "0000 0100 0",
    "0000 0101 0",
    "0000 0110 1",
    "0000 1000", //
    "0000 0011 01",
    "0000 0011 1",
    "0000 0100 1",
    "0000 0110 0", //
    "0000 0010 01",
    "0000 0011 00",
    "0000 0010 11",
    "0000 0010 10", //
    "0000 0001 01",
    "0000 0010 00",
    "0000 0001 11",
    "0000 0001 10", //
    "0000 0000 01",
    "0000 0001 00",
    "0000 0000 11",
    "0000 0000 10", //
];

/// Table 9-5, `nC == -1`: the DC levels of color in 4:2:0. Row n has the codes for n levels, of which 0 to 3 are trailing ones.
pub(crate) const DC_FOUR: [&str; 20] = [
    "01",
    "",
    "",
    "", //
    "0001 11",
    "1",
    "",
    "", //
    "0001 00",
    "0001 10",
    "001",
    "", //
    "0000 11",
    "0000 011",
    "0000 010",
    "0001 01", //
    "0000 10",
    "0000 0011",
    "0000 0010",
    "0000 000", //
];

/// Table 9-5, `nC == -2`: the DC levels of color in 4:2:2. Row n has the codes for n levels, of which 0 to 3 are trailing ones.
const DC_EIGHT: [&str; 36] = [
    "1",
    "",
    "",
    "", //
    "0001 111",
    "01",
    "",
    "", //
    "0001 110",
    "0001 101",
    "001",
    "", //
    "0000 0011 1",
    "0001 100",
    "0001 011",
    "0000 1", //
    "0000 0011 0",
    "0000 0010 1",
    "0001 010",
    "0000 01", //
    "0000 0001 11",
    "0000 0001 10",
    "0000 0010 0",
    "0001 001", //
    "0000 0000 111",
    "0000 0000 110",
    "0000 0001 01",
    "0001 000", //
    "0000 0000 0111",
    "0000 0000 0110",
    "0000 0000 101",
    "0000 0001 00", //
    "0000 0000 0011 1",
    "0000 0000 0101",
    "0000 0000 0100",
    "0000 0000 100", //
];

/// Tables 9-7 and 9-8: how many zeros come before the last level of a block, by how many levels there are, from 1 on.
pub(crate) const ZERO_CODES: [&[&str]; 15] = [
    &[
        "1",
        "011",
        "010",
        "0011",
        "0010",
        "0001 1",
        "0001 0",
        "0000 11",
        "0000 10",
        "0000 011",
        "0000 010",
        "0000 0011",
        "0000 0010",
        "0000 0001 1",
        "0000 0001 0",
        "0000 0000 1",
    ],
    &[
        "111", "110", "101", "100", "011", "0101", "0100", "0011", "0010", "0001 1", "0001 0",
        "0000 11", "0000 10", "0000 01", "0000 00",
    ],
    &[
        "0101", "111", "110", "101", "0100", "0011", "100", "011", "0010", "0001 1", "0001 0",
        "0000 01", "0000 1", "0000 00",
    ],
    &[
        "0001 1", "111", "0101", "0100", "110", "101", "100", "0011", "011", "0010", "0001 0",
        "0000 1", "0000 0",
    ],
    &[
        "0101", "0100", "0011", "111", "110", "101", "100", "011", "0010", "0000 1", "0001",
        "0000 0",
    ],
    &[
        "0000 01", "0000 1", "111", "110", "101", "100", "011", "010", "0001", "001", "0000 00",
    ],
    &[
        "0000 01", "0000 1", "101", "100", "011", "11", "010", "0001", "001", "0000 00",
    ],
    &[
        "0000 01", "0001", "0000 1", "011", "11", "10", "010", "001", "0000 00",
    ],
    &[
        "0000 01", "0000 00", "0001", "11", "10", "001", "01", "0000 1",
    ],
    &["0000 1", "0000 0", "001", "11", "10", "01", "0001"],
    &["0000", "0001", "001", "010", "1", "011"],
    &["0000", "0001", "01", "1", "001"],
    &["000", "001", "1", "01"],
    &["00", "01", "1"],
    &["0", "1"],
];

/// Table 9-9 (a): the same for the DC levels of color in 4:2:0.
pub(crate) const DC_FOUR_ZERO_CODES: [&[&str]; 3] =
    [&["1", "01", "001", "000"], &["1", "01", "00"], &["1", "0"]];

/// Table 9-9 (b): the same for the DC levels of color in 4:2:2.
const DC_EIGHT_ZERO_CODES: [&[&str]; 7] = [
    &[
        "1", "010", "011", "0010", "0011", "0001", "0000 1", "0000 0",
    ],
    &["000", "01", "001", "100", "101", "110", "111"],
    &["000", "001", "01", "10", "110", "111"],
    &["110", "00", "01", "10", "111"],
    &["00", "01", "10", "11"],
    &["00", "01", "1"],
    &["0", "1"],
];

/// Table 9-10: how many zeros come right before a level, by how many are left, from 1 to 7 or more.
pub(crate) const RUN_CODES: [&[&str]; 7] = [
    &["1", "0"],
    &["1", "01", "00"],
    &["11", "10", "01", "00"],
    &["11", "10", "01", "001", "000"],
    &["11", "10", "011", "010", "001", "000"],
    &["11", "000", "001", "011", "010", "101", "100"],
    &[
        "111",
        "110",
        "101",
        "100",
        "011",
        "010",
        "001",
        "0001",
        "00001",
        "000001",
        "0000001",
        "00000001",
        "000000001",
        "0000000001",
        "00000000001",
    ],
];
#[cfg(test)]
mod tests {
    use super::{
        COUNTS, Codes, DC_EIGHT_COUNTS, DC_EIGHT_ZEROS, DC_FOUR_COUNTS, DC_FOUR_ZEROS, RUNS, ZEROS,
    };

    /// How many of all 16-bit words start with no code.
    fn unused(codes: &Codes) -> usize {
        let words = (0..=u16::MAX).map(|word| u64::from(word) << 48);
        words.filter(|&word| codes.first(word).0 == 0).count()
    }

    #[test]
    fn nearly_all_bits_are_a_code() {
        // Where codes are missing in the standard, they are those with the most zeros.
        assert_eq!(COUNTS.each_ref().map(unused), [2, 8, 64]);
        assert_eq!(unused(&DC_FOUR_COUNTS), 0);
        assert_eq!(unused(&DC_EIGHT_COUNTS), 56);
        assert_eq!(ZEROS.each_ref().map(unused).iter().sum::<usize>(), 128);
        assert_eq!(unused(&ZEROS[0]), 128);
        assert_eq!(DC_FOUR_ZEROS.each_ref().map(unused), [0; 3]);
        assert_eq!(DC_EIGHT_ZEROS.each_ref().map(unused), [0; 7]);
        assert_eq!(RUNS.each_ref().map(unused), [0, 0, 0, 0, 0, 0, 32]);
    }

    #[test]
    fn a_code_ends_where_the_standard_says() {
        // Two levels without a trailing 1, and what follows.
        assert_eq!(COUNTS[0].first(0b0000_0111_1010 << 52), (8, 8));
        // 13 levels of which one is a trailing 1: the code with the most zeros.
        assert_eq!(COUNTS[0].first(0b11 << 48), (15, 13 * 4 + 1));
        // Codes without any 1.
        assert_eq!(ZEROS[14].first(0), (1, 0));
        assert_eq!(DC_FOUR_COUNTS.first(1), (7, 4 * 4 + 3));
        assert_eq!(COUNTS[0].first(0), (0, 0));
    }
}
