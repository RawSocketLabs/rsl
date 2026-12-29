//! Codes of different lengths, which are shorter for what is more frequent (Huffman coding, annexes C and K.2).

use alloc::vec::Vec;
use core::array;
use core::cmp::Reverse;

/// How many bits the longest codes may have.
const LONGEST: usize = 16;

/// How many values there are, and one that stands for the code with only ones. That one is not for use, as the end of
/// the data is filled up with ones.
const ALL: usize = 257;

/// How often each value is to be written.
#[derive(Clone, Debug)]
pub(crate) struct Counts([u64; ALL]);

/// A code for each value that is written.
#[derive(Clone, Debug)]
pub(crate) struct Codes {
    /// How many codes there are of each length, from one bit on.
    lengths: [u8; LONGEST],

    /// The values, those with the shortest codes first.
    values: Vec<u8>,

    /// The code of each value and how many bits it has.
    by_value: [(u16, u8); 256],
}

impl Counts {
    /// None so far.
    pub(crate) const fn new() -> Self {
        let mut counts = [0; ALL];
        counts[ALL - 1] = 1;
        Self(counts)
    }

    /// Counts a value once more.
    pub(crate) fn add(&mut self, value: u8) {
        self.0[usize::from(value)] += 1;
    }

    /// Codes that make the whole as short as it can be, or nearly so if any would be longer than 16 bits.
    pub(crate) fn codes(&self) -> Codes {
        let sizes = self.sizes();
        let mut lengths = [0_u16; ALL];
        for &size in sizes.iter().filter(|size| **size > 0) {
            lengths[size] += 1;
        }
        shorten(&mut lengths);
        // The code with only ones is the last one of the longest.
        if let Some(longest) = lengths.iter_mut().rfind(|count| **count > 0) {
            *longest -= 1;
        }
        let mut values: Vec<u8> = (0..=u8::MAX)
            .filter(|&value| sizes[usize::from(value)] > 0)
            .collect();
        values.sort_by_key(|&value| sizes[usize::from(value)]);
        // There can't be more than 255 of a length that is left, as no code has only ones.
        let lengths = array::from_fn(|index| u8::try_from(lengths[index + 1]).unwrap_or(u8::MAX));
        Codes::new(lengths, values)
    }

    /// How many bits the code of each value would have if there were no limit, or 0 if the value is not written
    /// (figure K.1).
    fn sizes(&self) -> [usize; ALL] {
        let mut sizes = [0; ALL];
        let counts = self.0.iter().enumerate();
        let mut groups: Vec<(u64, Vec<usize>)> = counts
            .filter(|(_, count)| **count > 0)
            .map(|(value, &count)| (count, [value].into()))
            .collect();
        // The two rarest groups become one, until there is only one. Each time, all codes in them get a bit longer.
        while groups.len() > 1 {
            groups.sort_by_key(|(count, _)| Reverse(*count));
            let rarest = groups.split_off(groups.len() - 2);
            let count = rarest.iter().map(|(count, _)| count).sum();
            let values: Vec<usize> = rarest.into_iter().flat_map(|(_, values)| values).collect();
            for &value in &values {
                sizes[value] += 1;
            }
            groups.push((count, values));
        }
        sizes
    }
}

/// Changes how many codes there are of each length so that none has more than [`LONGEST`] bits (figure K.3).
fn shorten(lengths: &mut [u16; ALL]) {
    for length in (LONGEST + 1..ALL).rev() {
        while lengths[length] > 0 {
            // Of two codes that only differ in the last bit, one gets the place of both, a bit shorter. The other one
            // shares the place of an even shorter code, which gets a bit longer for that.
            let Some(shorter) = (1..length - 1).rfind(|&shorter| lengths[shorter] > 0) else {
                break;
            };
            lengths[length] -= 2;
            lengths[length - 1] += 1;
            lengths[shorter + 1] += 2;
            lengths[shorter] -= 1;
        }
    }
}

impl Codes {
    /// Those with these lengths (figures C.1 to C.3).
    fn new(lengths: [u8; LONGEST], values: Vec<u8>) -> Self {
        let mut codes = [(0, 0); 256];
        let mut rest = values.iter();
        let mut next = 0_u16;
        for (size, &count) in (1..).zip(&lengths) {
            // A code of one bit more has a 0 after it.
            next = next.wrapping_mul(2);
            for &value in rest.by_ref().take(count.into()) {
                codes[usize::from(value)] = (next, size);
                next += 1;
            }
        }
        Self {
            lengths,
            values,
            by_value: codes,
        }
    }

    /// The code of a value that was counted, and how many bits it has.
    pub(crate) fn code(&self, value: u8) -> (u16, u8) {
        self.by_value[usize::from(value)]
    }

    /// What a file says of them: how many there are of each length, and their values (section B.2.4.2).
    pub(crate) fn write(&self, output: &mut Vec<u8>) {
        output.extend(self.lengths);
        output.extend(&self.values);
    }
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;

    /// How many bits all values together take.
    fn total(counts: &[(u8, u64)], codes: &Codes) -> u64 {
        let sizes = counts
            .iter()
            .map(|&(value, count)| count * u64::from(codes.code(value).1));
        sizes.sum()
    }

    /// The codes for values that are written this often.
    fn codes(counts: &[(u8, u64)]) -> Codes {
        let mut all = Counts::new();
        for &(value, count) in counts {
            all.0[usize::from(value)] += count;
        }
        all.codes()
    }

    /// Checks that codes can be told from each other, and that there is no code with only ones.
    fn check(counts: &[(u8, u64)], codes: &Codes) {
        let used = counts.iter().map(|&(value, _)| codes.code(value));
        for (index, (code, size)) in used.clone().enumerate() {
            assert!((1..=16).contains(&size), "{code:b}: {size}");
            let first = u32::from(code) << (16 - size);
            let next = first + (1 << (16 - size));
            assert!(next < 1 << 16, "{code:b} has only ones");
            for (other, size) in used.clone().skip(index + 1) {
                let other = u32::from(other) << (16 - size);
                let last = other + (1 << (16 - size));
                assert!(next <= other || last <= first, "{code:b} and {other:b}");
            }
        }
    }

    #[test]
    fn a_single_value_has_a_code_of_one_bit() {
        assert_eq!(codes(&[(7, 100)]).code(7), (0, 1));
    }

    #[test]
    fn codes_of_one_length_can_be_almost_all() {
        // With the one that is not for use, there are 256 of 8 bits.
        let counts: Vec<(u8, u64)> = (0..u8::MAX).map(|value| (value, 1)).collect();
        let codes = codes(&counts);
        check(&counts, &codes);
        assert!(counts.iter().all(|&(value, _)| codes.code(value).1 == 8));
    }

    #[test]
    fn codes_have_no_more_than_16_bits() {
        // Without a limit, each of these has a bit more than the one after it.
        let mut counts = [(0, 1); 40];
        for index in 1..counts.len() {
            let before = counts[..index].iter().map(|(_, count)| count).sum::<u64>();
            counts[index] = (u8::try_from(index).unwrap(), before + 1);
        }
        let codes = codes(&counts);
        check(&counts, &codes);
        assert_eq!(codes.code(39), (0, 1));
        assert_eq!(codes.code(0).1, 16);
    }

    proptest! {
        #[test]
        fn no_other_codes_make_it_shorter(counts in vec(200..10_000_u64, 1..=256)) {
            let counts: Vec<(u8, u64)> = (0..=u8::MAX).zip(counts).collect();
            let codes = codes(&counts);
            check(&counts, &codes);

            // What Huffman's method gives: the sum of all groups it makes. The one with the code that is not for use
            // counts less than each value does.
            let mut groups: Vec<u64> = counts.iter().map(|&(_, count)| count).collect();
            groups.push(1);
            let mut ideal = 0;
            while groups.len() > 1 {
                groups.sort_unstable_by_key(|&count| Reverse(count));
                let two = groups.split_off(groups.len() - 2).iter().sum::<u64>();
                ideal += two;
                groups.push(two);
            }
            let total = total(&counts, &codes);
            // These counts are too even for a code of more than 16 bits.
            prop_assert!(total <= ideal, "{total} for {ideal}");
        }
    }
}
