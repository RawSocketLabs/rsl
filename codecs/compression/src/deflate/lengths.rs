//! Finds the best Huffman code for a block, and the bits of its symbols.

use alloc::vec;
use alloc::vec::Vec;
use core::ops::{Shl, Shr};

use super::code::MOST_BITS;

/// The bits that stand for a symbol.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Bits {
    /// The bits, in the order in which they are written: the first one is the lowest.
    pub(super) value: u16,

    /// How many there are. 0 if the symbol has none.
    pub(super) count: u8,
}

impl Bits {
    /// Those of all symbols, from how many each has: RFC 1951, section 3.2.2.
    pub(super) fn of(lengths: &[u8]) -> Vec<Self> {
        let mut counts = [0_u16; MOST_BITS + 1];
        for &length in lengths {
            counts[usize::from(length)] += 1;
        }
        counts[0] = 0;
        let mut next = [0_u16; MOST_BITS + 1];
        for bits in 1..=MOST_BITS {
            next[bits] = (next[bits - 1] + counts[bits - 1]).shl(1_u32);
        }
        let bits = lengths.iter().map(|&count| {
            if count == 0 {
                return Self::default();
            }
            let place = &mut next[usize::from(count)];
            let value = place.reverse_bits().shr(16 - u32::from(count));
            *place += 1;
            Self { value, count }
        });
        bits.collect()
    }
}

/// An entry in the lists of [`lengths`].
#[derive(Clone, Copy, Debug)]
struct Item {
    /// How often its symbols occur, all together.
    weight: u32,

    /// Whether it is a single symbol, and not two items of the list before.
    is_symbol: bool,
}

/// How many bits each symbol gets, at most `most`, so that all together have as few as they can. 0 for symbols that
/// do not occur, but at least two get one, as some decoders fail on codes with fewer.
///
/// This is the package-merge algorithm. Each symbol can be bought once for each number of bits. Pairs of the cheapest
/// items for one number of bits compete with the symbols for one bit less.
pub(super) fn lengths(counts: &[u32], most: usize) -> Vec<u8> {
    let mut symbols: Vec<(u32, usize)> = counts
        .iter()
        .enumerate()
        .filter(|&(_, &count)| count > 0)
        .map(|(symbol, &count)| (count, symbol))
        .collect();
    let unused = (0..counts.len()).filter(|&symbol| counts[symbol] == 0);
    let missing = 2_usize.saturating_sub(symbols.len());
    symbols.extend(unused.take(missing).map(|symbol| (0, symbol)));
    symbols.sort_unstable();

    let mut lists: Vec<Vec<Item>> = Vec::with_capacity(most);
    for _ in 0..most {
        let pairs = lists.last().map(Vec::as_slice).unwrap_or_default();
        let mut pairs = pairs.chunks_exact(2).map(|pair| Item {
            weight: pair[0].weight + pair[1].weight,
            is_symbol: false,
        });
        let mut pair = pairs.next();
        let mut list = Vec::with_capacity(2 * symbols.len());
        for &(weight, _) in &symbols {
            while let Some(item) = pair.filter(|item| item.weight < weight) {
                list.push(item);
                pair = pairs.next();
            }
            list.push(Item {
                weight,
                is_symbol: true,
            });
        }
        list.extend(pair.into_iter().chain(pairs));
        lists.push(list);
    }

    // A symbol has as many bits as there are lists in which it was bought.
    let mut lengths = vec![0; counts.len()];
    let mut taken = 2 * symbols.len() - 2;
    for list in lists.iter().rev() {
        let bought = list[..taken].iter().filter(|item| item.is_symbol).count();
        for &(_, symbol) in &symbols[..bought] {
            lengths[symbol] += 1;
        }
        taken = 2 * (taken - bought);
    }
    lengths
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;

    use super::lengths;

    /// The fewest bits that these counts can take, found by trying every way to give each of them 1 to `most` bits.
    /// `free` is how many sequences of `most` bits are left.
    fn fewest(counts: &[u32], most: usize, free: usize) -> Option<u32> {
        let Some((count, rest)) = counts.split_first() else {
            return Some(0);
        };
        let ways = (1..=most).filter_map(|bits| {
            let free = free.checked_sub(1 << (most - bits))?;
            let others = fewest(rest, most, free)?;
            Some(others + count * u32::try_from(bits).ok()?)
        });
        ways.min()
    }

    #[test]
    fn no_other_code_is_shorter() {
        let mut seed = 1_u32;
        for round in 0..2_000 {
            let mut next = |end: u32| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (seed >> 16) % end
            };
            let (len, most) = (2 + next(5), 3 + next(2) as usize);
            let mut counts = Vec::new();
            for _ in 0..len {
                let end = 1 << next(8);
                counts.push(1 + next(end));
            }
            let lengths = lengths(&counts, most);
            let bits = counts.iter().zip(&lengths);
            let bits: u32 = bits.map(|(count, &bits)| count * u32::from(bits)).sum();
            assert_eq!(
                Some(bits),
                fewest(&counts, most, 1 << most),
                "{round}: {counts:?}"
            );
        }
    }

    #[test]
    fn all_sequences_are_used_and_none_is_too_long() {
        // With these, the best code has a symbol of 1 bit, one of 2, one of 3 and so on.
        let mut counts = vec![1_u32, 1];
        while counts.len() < 30 {
            counts.push(counts[counts.len() - 1] + counts[counts.len() - 2]);
        }
        for (most, longest) in [(15, 15), (7, 7), (40, 29)] {
            let lengths = lengths(&counts, most);
            assert_eq!(lengths.iter().max(), Some(&longest));
            let used: u64 = lengths.iter().map(|&bits| 1 << (40 - bits)).sum();
            assert_eq!(used, 1 << 40, "{most}");
        }
    }

    #[test]
    fn there_are_at_least_two() {
        assert_eq!(lengths(&[0, 0, 0], 15), [1, 1, 0]);
        assert_eq!(lengths(&[0, 0, 9], 15), [1, 0, 1]);
        assert_eq!(lengths(&[3, 0, 9], 15), [1, 0, 1]);
    }
}
