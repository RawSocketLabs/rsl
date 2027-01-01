//! Reads numbers that share bits, so that a likely one takes less than one bit (section 9.3, CABAC).
//!
//! Each number is a row of decisions, which are 0 or 1. How likely each of them is depends on its context: on what the
//! number is for, on what is known already, and on how the decisions with this context went before.

use core::ops::{BitAnd, BitXor, Shl, Shr};

use crate::Error;
use crate::bits::Bits;
use crate::decoder::contexts::{Contexts, Residual};
use crate::decoder::levels::Levels;
use crate::decoder::motion::Vector;

/// Reads the numbers of a slice.
pub(crate) struct Arithmetic<'a> {
    /// The place after all bits that are in `value`.
    bits: Bits<'a>,

    contexts: &'a mut Contexts,

    /// How large the range is that the next decision splits: 256 to 510 (`codIRange`).
    range: u32,

    /// Where the stream is in this range (`codIOffset`), and after that the next bits, so that they are not needed one
    /// by one.
    value: u64,

    /// How many such bits there are.
    more: u32,

    /// How many bits the rest of the largest level can have.
    most_size: u32,
}

impl<'a> Arithmetic<'a> {
    /// Starts at the next byte, with contexts that are at their start. `sample_bits` is how many a sample has at most.
    pub(crate) fn new(
        mut bits: Bits<'a>,
        contexts: &'a mut Contexts,
        sample_bits: u8,
    ) -> Result<Self, Error> {
        bits.align(true, "cabac_alignment_one_bit")?;
        let mut all = Self {
            bits,
            contexts,
            range: 0,
            value: 0,
            more: 0,
            // No level is over 2^(7 + bits) (section 7.4.5.3.3). What is read is the part over 14, and only how many
            // digits it has is limited, so that a level can be too large by up to 13. If luma and color have different
            // depths, the larger one counts for both.
            most_size: 6 + u32::from(sample_bits),
        };
        all.start()?;
        Ok(all)
    }

    /// Starts to decode at the next bit (section 9.3.1.2). The contexts stay as they are.
    pub(crate) fn start(&mut self) -> Result<(), Error> {
        self.range = 510;
        self.more = 48;
        self.value = self.bits.load(9 + self.more);
        // With such a value, it would not be in the range.
        if self.value.shr(self.more) >= self.range.into() {
            return Err(Error::Value("codIOffset"));
        }
        Ok(())
    }

    /// The bits after the last decision, which must have been one that [`ends`](Self::ends) something.
    pub(crate) fn stop(&mut self) -> &mut Bits<'a> {
        self.bits.back(self.more);
        self.more = 0;
        &mut self.bits
    }

    /// Makes sure that the decisions so far didn't need more bits than there are.
    pub(crate) fn check(&self) -> Result<(), Error> {
        self.bits.check(self.more)
    }

    /// The next decision with this context (section 9.3.3.2.1).
    fn decide(&mut self, context: usize) -> bool {
        let state = self.contexts.get(context);
        let row = &UNLIKELY[usize::from(state.shr(1_u32).bitand(63))];
        let unlikely = u32::from(row[self.range.shr(6_u32).bitand(3) as usize]);
        self.range -= unlikely;
        let likely = u64::from(self.range).shl(self.more);
        let is_likely = self.value < likely;
        let decision = u8::from(is_likely).bitxor(1).bitxor(state.bitand(1));
        if is_likely {
            *state = AFTER_LIKELY[usize::from(state.bitand(127))];
        } else {
            *state = AFTER_UNLIKELY[usize::from(state.bitand(127))];
            self.value -= likely;
            self.range = unlikely;
        }
        self.widen();
        decision == 1
    }

    /// A decision that can go both ways (section 9.3.3.2.3).
    fn toss(&mut self) -> bool {
        self.more -= 1;
        let half = u64::from(self.range).shl(self.more);
        let decision = self.value >= half;
        if decision {
            self.value -= half;
        }
        self.fill();
        decision
    }

    /// The decision whether something ends here, after which no other can follow if so (section 9.3.3.2.4).
    pub(crate) fn ends(&mut self) -> bool {
        self.range -= 2;
        let is_end = self.value >= u64::from(self.range).shl(self.more);
        if !is_end {
            self.widen();
        }
        is_end
    }

    /// Makes the range at least 256 again (section 9.3.3.2.2).
    fn widen(&mut self) {
        // It is at least 6, so this is at most 6.
        let shift = self.range.leading_zeros() - 23;
        self.range = self.range.shl(shift);
        self.more -= shift;
        self.fill();
    }

    /// Makes sure that there are enough bits for the next decision.
    fn fill(&mut self) {
        if self.more < 8 {
            self.value = self.value.shl(48_u32).bitxor(self.bits.load(48));
            self.more += 48;
        }
    }

    /// Whether a macroblock is skipped in a P slice (`mb_skip_flag`). `near` is how many of those on the left and above
    /// are not.
    pub(crate) fn is_skipped(&mut self, near: usize) -> bool {
        self.decide(11 + near)
    }

    /// The same in a B slice.
    pub(crate) fn is_skipped_in_b(&mut self, near: usize) -> bool {
        self.decide(24 + near)
    }

    /// Whether the macroblocks of a pair have the rows of one field each (`mb_field_decoding_flag`). `near` is how many of
    /// the pairs on the left and above do.
    pub(crate) fn is_field(&mut self, near: usize) -> bool {
        self.decide(70 + near)
    }

    /// The kind of a macroblock in an I slice (`mb_type`, table 9-36). `near` is how many of those on the left and above
    /// are not predicted block by block.
    pub(crate) fn kind(&mut self, near: usize) -> u8 {
        self.own_kind(3 + near, [6, 7, 8, 9, 10])
    }

    /// The same in a P slice (table 9-37), where those of I slices count from 5 on.
    pub(crate) fn kind_in_p(&mut self) -> u8 {
        if self.decide(14) {
            return 5 + self.own_kind(17, [18, 19, 19, 20, 20]);
        }
        let first = self.decide(15);
        let second = self.decide(16 + usize::from(first));
        match (first, second) {
            (false, false) => 0,
            (true, true) => 1,
            (true, false) => 2,
            (false, true) => 3,
        }
    }

    /// The same in a B slice, where those of I slices count from 23 on. `near` is how many of the macroblocks on the
    /// left and above are neither skipped nor of kind 0.
    pub(crate) fn kind_in_b(&mut self, near: usize) -> u8 {
        if !self.decide(27 + near) {
            return 0;
        }
        if !self.decide(30) {
            return 1 + u8::from(self.decide(32));
        }
        let mut bits = u8::from(self.decide(31));
        for _ in 0..3 {
            bits = 2 * bits + u8::from(self.decide(32));
        }
        match bits {
            0..8 => 3 + bits,
            13 => 23 + self.own_kind(32, [33, 34, 34, 35, 35]),
            14 => 11,
            15 => 22,
            _ => 2 * bits + u8::from(self.decide(32)) - 4,
        }
    }

    /// The kind of a macroblock that doesn't depend on other pictures. These are the contexts for whether it is
    /// predicted as a whole or stored as it is, for whether luma has levels, whether color has, whether color has more
    /// than DC levels, and for the two bits of the mode.
    fn own_kind(&mut self, first: usize, [luma, color, more, high, low]: [usize; 5]) -> u8 {
        if !self.decide(first) {
            return 0;
        }
        if self.ends() {
            return 25;
        }
        let has_levels = self.decide(luma);
        let color = if self.decide(color) {
            1 + u8::from(self.decide(more))
        } else {
            0
        };
        let predicted = 2 * u8::from(self.decide(high)) + u8::from(self.decide(low));
        1 + predicted + 4 * color + 12 * u8::from(has_levels)
    }

    /// How a block of 8x8 is divided in a P slice (`sub_mb_type`, table 9-38).
    pub(crate) fn division(&mut self) -> u8 {
        if self.decide(21) {
            0
        } else if !self.decide(22) {
            1
        } else if self.decide(23) {
            2
        } else {
            3
        }
    }

    /// The same in a B slice, where 0 is for a block whose place is not stored at all.
    pub(crate) fn division_in_b(&mut self) -> u8 {
        if !self.decide(36) {
            return 0;
        }
        if !self.decide(37) {
            return 1 + u8::from(self.decide(39));
        }
        let mut kind = 3;
        if self.decide(38) {
            if self.decide(39) {
                return 11 + u8::from(self.decide(39));
            }
            kind = 7;
        }
        kind += 2 * u8::from(self.decide(39));
        kind + u8::from(self.decide(39))
    }

    /// Which picture of a list a block comes from (`name`), `most` at the largest. `near` says which of the blocks on
    /// the left (1) and above (2) come from another one than the first.
    pub(crate) fn index(&mut self, near: usize, most: u8, name: &'static str) -> Result<u8, Error> {
        let mut context = 54 + near;
        let mut index = 0;
        while self.decide(context) {
            context = if index == 0 { 58 } else { 59 };
            index += 1;
            if index > most {
                return Err(Error::Value(name));
            }
        }
        Ok(index)
    }

    /// How a vector differs from the one that was expected (`name`). `near` is the sum of how much those of the blocks on
    /// the left and above do, without their signs, across and down.
    pub(crate) fn change(&mut self, near: [u16; 2], name: &'static str) -> Result<Vector, Error> {
        Ok(Vector {
            x: self.change_along(40, near[0], name)?,
            y: self.change_along(47, near[1], name)?,
        })
    }

    /// The same for one direction, whose contexts start at `first`.
    fn change_along(&mut self, first: usize, near: u16, name: &'static str) -> Result<i16, Error> {
        let start = match near {
            0..=2 => 0,
            3..=32 => 1,
            _ => 2,
        };
        if !self.decide(first + start) {
            return Ok(0);
        }
        let mut size = 1;
        let mut context = first + 3;
        while size < 9 && self.decide(context) {
            size += 1;
            context = (context + 1).min(first + 6);
        }
        if size == 9 {
            // None is over 2^15, for which 12 digits are enough.
            size += self.rest(3, 12, name)?;
        }
        let change = if self.toss() { -size } else { size };
        i16::try_from(change).map_err(|_| Error::Value(name))
    }

    /// Whether the frequencies come in blocks of 8x8 (`transform_size_8x8_flag`). `near` is for how many of the
    /// macroblocks on the left and above that is so.
    pub(crate) fn has_eight(&mut self, near: usize) -> bool {
        self.decide(399 + near)
    }

    /// The mode of a block, or nothing if it is the one that was expected (`prev_intra4x4_pred_mode_flag` and
    /// `rem_intra4x4_pred_mode`).
    pub(crate) fn mode(&mut self) -> Option<u8> {
        if self.decide(68) {
            return None;
        }
        let mode = u8::from(self.decide(69));
        let mode = mode + 2 * u8::from(self.decide(69));
        Some(mode + 4 * u8::from(self.decide(69)))
    }

    /// How color is predicted (`intra_chroma_pred_mode`). `near` is how many of the macroblocks on the left and above
    /// have another mode than 0.
    pub(crate) fn color_mode(&mut self, near: usize) -> u8 {
        let mut mode = 0;
        let mut context = 64 + near;
        while mode < 3 && self.decide(context) {
            mode += 1;
            context = 67;
        }
        mode
    }

    /// Which blocks of 8x8 of luma have levels (the first bits of `coded_block_pattern`). `left` and `above` say the
    /// same of the macroblocks there.
    pub(crate) fn pattern(&mut self, left: u8, above: u8) -> u8 {
        let mut pattern = 0_u8;
        for block in 0..4_u32 {
            let left = match block {
                0 | 2 => left.shr(block + 1),
                _ => pattern.shr(block - 1),
            };
            let above = match block {
                0 | 1 => above.shr(block + 2),
                _ => pattern.shr(block - 2),
            };
            let near = (1 - left.bitand(1)) + 2 * (1 - above.bitand(1));
            pattern += u8::from(self.decide(73 + usize::from(near))).shl(block);
        }
        pattern
    }

    /// Which levels color has (the last bits of `coded_block_pattern`). `left` and `above` say the same of the
    /// macroblocks there.
    pub(crate) fn color_pattern(&mut self, left: u8, above: u8) -> u8 {
        let near = usize::from(left > 0) + 2 * usize::from(above > 0);
        if !self.decide(77 + near) {
            return 0;
        }
        let near = usize::from(left == 2) + 2 * usize::from(above == 2);
        1 + u8::from(self.decide(81 + near))
    }

    /// How the quantizer changes (`mb_qp_delta`): from `-1 - most` to `most`. `has_step` is whether it did so in the
    /// macroblock before.
    pub(crate) fn step(&mut self, has_step: bool, most: i8) -> Result<i8, Error> {
        let mut context = 60 + usize::from(has_step);
        // 1, -1, 2, -2 and so on, up to `most`, `-most` and `-1 - most`, before which there is no `1 + most`.
        let last = 2 * most.unsigned_abs() + 2;
        let mut number = 0;
        while number <= last && self.decide(context) {
            context = if number == 0 { 62 } else { 63 };
            number += 1;
        }
        if number > last || number == last - 1 {
            return Err(Error::Value("mb_qp_delta"));
        }
        let half = number.div_ceil(2).cast_signed();
        Ok(if number.bitand(1) == 1 { half } else { -half })
    }

    /// Reads the levels of a block, and says how many there are. `near` says which of the blocks on the left (1) and
    /// above (2) have any. It is nothing if this block has some for sure.
    pub(crate) fn levels(
        &mut self,
        levels: &mut Levels,
        kind: &Residual,
        near: Option<usize>,
    ) -> Result<u8, Error> {
        levels.clear();
        if near.is_some_and(|near| !self.decide(kind.coded + near)) {
            return Ok(0);
        }
        let mut is_last = false;
        for (place, &(step, last)) in (0..).zip(kind.steps) {
            if self.decide(kind.place + usize::from(step)) {
                levels.add(place);
                is_last = self.decide(kind.last + usize::from(last));
                if is_last {
                    break;
                }
            }
        }
        if !is_last {
            // Then there is one at the last place.
            levels.add(kind.steps.len().to_le_bytes()[0]);
        }
        let (mut ones, mut larger) = (0, 0);
        for level in levels.values_mut().iter_mut().rev() {
            let context = if larger > 0 { 0 } else { 4.min(1 + ones) };
            let mut size = 1;
            if self.decide(kind.level + context) {
                size = 2;
                let context = kind.level + 5 + larger.min(kind.most_larger);
                while size < 15 && self.decide(context) {
                    size += 1;
                }
                if size == 15 {
                    size += self.rest(0, self.most_size, "coeff_abs_level_minus1")?;
                }
                larger += 1;
            } else {
                ones += 1;
            }
            *level = if self.toss() { -size } else { size };
        }
        Ok(levels.count())
    }

    /// What is left of a large number: an Exp-Golomb code with 1 for 0 (section 9.3.2.3), whose smallest one has
    /// `least` digits, and the largest `most` more.
    fn rest(&mut self, least: u32, most: u32, name: &'static str) -> Result<i32, Error> {
        let mut size = 0;
        while self.toss() {
            size += 1;
            if size > most {
                return Err(Error::Value(name));
            }
        }
        let mut rest = 1;
        for _ in 0..least + size {
            rest = 2 * rest + i32::from(self.toss());
        }
        Ok(rest - 1_i32.shl(least))
    }
}

/// How much of the range is for the less likely decision, for each state and each quarter of the range (table 9-44).
static UNLIKELY: [[u8; 4]; 64] = [
    [128, 176, 208, 240],
    [128, 167, 197, 227],
    [128, 158, 187, 216],
    [123, 150, 178, 205],
    [116, 142, 169, 195],
    [111, 135, 160, 185],
    [105, 128, 152, 175],
    [100, 122, 144, 166],
    [95, 116, 137, 158],
    [90, 110, 130, 150],
    [85, 104, 123, 142],
    [81, 99, 117, 135],
    [77, 94, 111, 128],
    [73, 89, 105, 122],
    [69, 85, 100, 116],
    [66, 80, 95, 110],
    [62, 76, 90, 104],
    [59, 72, 86, 99],
    [56, 69, 81, 94],
    [53, 65, 77, 89],
    [51, 62, 73, 85],
    [48, 59, 69, 80],
    [46, 56, 66, 76],
    [43, 53, 63, 72],
    [41, 50, 59, 69],
    [39, 48, 56, 65],
    [37, 45, 54, 62],
    [35, 43, 51, 59],
    [33, 41, 48, 56],
    [32, 39, 46, 53],
    [30, 37, 43, 50],
    [29, 35, 41, 48],
    [27, 33, 39, 45],
    [26, 31, 37, 43],
    [24, 30, 35, 41],
    [23, 28, 33, 39],
    [22, 27, 32, 37],
    [21, 26, 30, 35],
    [20, 24, 29, 33],
    [19, 23, 27, 31],
    [18, 22, 26, 30],
    [17, 21, 25, 28],
    [16, 20, 23, 27],
    [15, 19, 22, 25],
    [14, 18, 21, 24],
    [14, 17, 20, 23],
    [13, 16, 19, 22],
    [12, 15, 18, 21],
    [12, 14, 17, 20],
    [11, 14, 16, 19],
    [11, 13, 15, 18],
    [10, 12, 15, 17],
    [10, 12, 14, 16],
    [9, 11, 13, 15],
    [9, 11, 12, 14],
    [8, 10, 12, 14],
    [8, 9, 11, 13],
    [7, 9, 11, 12],
    [7, 9, 10, 12],
    [7, 8, 10, 11],
    [6, 8, 9, 11],
    [6, 7, 9, 10],
    [6, 7, 8, 9],
    [2, 2, 2, 2],
];

/// The state after the more likely decision (`transIdxMPS` in table 9-45).
static AFTER_LIKELY: [u8; 128] = {
    let mut all = [0; 128];
    let mut state = 0;
    while state < 128 {
        all[state as usize] = if state < 124 { state + 2 } else { state };
        state += 1;
    }
    all
};

/// The state after the less likely one, which becomes the more likely one from the first state (`transIdxLPS`).
static AFTER_UNLIKELY: [u8; 128] = {
    let mut all = [0; 128];
    let mut state = 0;
    while state < 64 {
        let next = 2 * NEXT[state];
        all[2 * state] = if state == 0 { next + 1 } else { next };
        all[2 * state + 1] = if state == 0 { next } else { next + 1 };
        state += 1;
    }
    all
};

/// `transIdxLPS` in table 9-45.
const NEXT: [u8; 64] = [
    0, 0, 1, 2, 2, 4, 4, 5, 6, 7, 8, 9, 9, 11, 11, 12, 13, 13, 15, 15, 16, 16, 18, 18, 19, 19, 21,
    21, 22, 22, 23, 24, 24, 25, 26, 26, 27, 27, 28, 29, 29, 30, 30, 30, 31, 32, 32, 33, 33, 33, 34,
    34, 35, 35, 35, 36, 36, 36, 37, 37, 37, 38, 38, 63,
];

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;
    use core::ops::{BitAnd, BitXor, Shl, Shr};

    use super::{AFTER_LIKELY, AFTER_UNLIKELY, Arithmetic, UNLIKELY};
    use crate::Error;
    use crate::bits::Bits;
    use crate::decoder::contexts::Contexts;

    /// The encoder of section 9.3.4. That the tables are right is for the clips to tell.
    struct Writer {
        contexts: Contexts,
        low: u32,
        range: u32,

        /// How many bits depend on the next one (`bitsOutstanding`).
        waiting: usize,
        bits: Vec<bool>,

        /// The number of the bit that is left out (`firstBitFlag`).
        first: Option<usize>,
    }

    impl Writer {
        fn new(quantizer: i8) -> Self {
            let mut contexts = Contexts::new();
            contexts.start(quantizer, None);
            Self {
                contexts,
                low: 0,
                range: 510,
                waiting: 0,
                bits: Vec::new(),
                first: Some(0),
            }
        }

        fn put(&mut self, bit: bool) {
            if self.first.take().is_none() {
                self.bits.push(bit);
            }
            self.bits.resize(self.bits.len() + self.waiting, !bit);
            self.waiting = 0;
        }

        /// Puts down the highest bit of `low`, or waits for the next one if it isn't known yet.
        fn shift(&mut self) {
            if self.low >= 512 || self.low < 256 {
                self.put(self.low >= 512);
                self.low = self.low.bitand(511);
            } else {
                self.low -= 256;
                self.waiting += 1;
            }
            self.low *= 2;
        }

        fn widen(&mut self) {
            while self.range < 256 {
                self.shift();
                self.range *= 2;
            }
        }

        fn decide(&mut self, context: usize, decision: bool) {
            let state = self.contexts.get(context);
            let row = UNLIKELY[usize::from(state.shr(1_u32))];
            let unlikely = u32::from(row[self.range.shr(6_u32).bitand(3) as usize]);
            self.range -= unlikely;
            if u8::from(decision) == state.bitand(1) {
                *state = AFTER_LIKELY[usize::from(*state)];
            } else {
                *state = AFTER_UNLIKELY[usize::from(*state)];
                self.low += self.range;
                self.range = unlikely;
            }
            self.widen();
        }

        fn toss(&mut self, decision: bool) {
            // Twice the range, but without a change to it.
            self.low = 2 * self.low + if decision { self.range } else { 0 };
            if self.low >= 1024 || self.low < 512 {
                self.put(self.low >= 1024);
                self.low = self.low.bitand(1023);
            } else {
                self.low -= 512;
                self.waiting += 1;
            }
        }

        fn end(&mut self, is_end: bool) {
            self.range -= 2;
            if is_end {
                self.low += self.range;
                self.range = 2;
                self.widen();
                self.put(self.low.shr(9_u32).bitand(1) == 1);
                self.bits.push(self.low.shr(8_u32).bitand(1) == 1);
                self.bits.push(true);
            } else {
                self.widen();
            }
        }

        /// The bytes, the last of which is filled up with zeros.
        fn bytes(&self) -> Vec<u8> {
            let byte = |bits: &[bool]| {
                let bits = (0..8).map(|at| u8::from(bits.get(at) == Some(&true)).shl(7 - at));
                bits.sum()
            };
            self.bits.chunks(8).map(byte).collect()
        }
    }

    /// Calls `read` with a decoder of what `write` puts down, which ends with a decision that says so.
    fn read_back<T>(
        write: impl FnOnce(&mut Writer),
        read: impl FnOnce(&mut Arithmetic<'_>) -> T,
    ) -> T {
        let mut writer = Writer::new(26);
        write(&mut writer);
        writer.end(true);
        let bytes = writer.bytes();
        let mut contexts = Contexts::new();
        contexts.start(26, None);
        let bits = Bits::new(&bytes).unwrap();
        read(&mut Arithmetic::new(bits, &mut contexts, 8).unwrap())
    }

    /// What there is to decide, from numbers that look random.
    fn decisions(seed: u32) -> impl Iterator<Item = (u32, usize, bool)> {
        let mut number = seed.bitxor(0x9E37_79B9);
        (0..5000).map(move |_| {
            number = number.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // Contexts with a low number mostly get the same decision, so that their state goes to the end.
            let context = number.shr(20_u32).bitand(15) as usize;
            let decision = number.shr(8_u32).bitand(63) < 32_u32.shr(context.min(5));
            (number.shr(28_u32), context, decision)
        })
    }

    #[test]
    fn decisions_are_read_as_they_were_written() {
        for seed in 0..50 {
            let write = |writer: &mut Writer| {
                for (kind, context, decision) in decisions(seed) {
                    match kind {
                        0 => writer.end(false),
                        1..4 => writer.toss(decision),
                        _ => writer.decide(context, decision),
                    }
                }
            };
            read_back(write, |all| {
                for (kind, context, decision) in decisions(seed) {
                    let read = match kind {
                        0 => all.ends().bitxor(decision),
                        1..4 => all.toss(),
                        _ => all.decide(context),
                    };
                    assert_eq!(read, decision, "seed {seed}");
                }
                assert_eq!(all.check(), Ok(()));
                assert!(all.ends());
                assert_eq!(all.stop().finish_after(), Ok(()));
            });
        }
    }

    #[test]
    fn a_start_that_is_not_in_the_range_is_refused() {
        // 509, 510 and 511.
        for (bytes, is_fine) in [
            ([0b1111_1110, 0b1100_0000], true),
            ([0b1111_1111, 0b0100_0000], false),
            ([0b1111_1111, 0b1100_0000], false),
        ] {
            let mut contexts = Contexts::new();
            let all = Arithmetic::new(Bits::new(&bytes).unwrap(), &mut contexts, 8);
            let expected = if is_fine {
                None
            } else {
                Some(Error::Value("codIOffset"))
            };
            assert_eq!(all.err(), expected);
        }
    }

    #[test]
    fn the_quantizer_changes_no_further_than_it_may() {
        let read = |number: usize, most: i8| {
            let write = |writer: &mut Writer| {
                for place in 0..=number {
                    writer.decide([61, 62, 63][place.min(2)], place < number);
                }
            };
            read_back(write, |all| all.step(true, most))
        };
        // 25 with 8 bits, and 43 with 14 (`mb_qp_delta`, section 7.4.5).
        for most in [25_i8, 43] {
            let last = 2 * usize::from(most.unsigned_abs()) + 2;
            assert_eq!(read(0, most), Ok(0));
            assert_eq!(read(1, most), Ok(1));
            assert_eq!(read(2, most), Ok(-1));
            assert_eq!(read(last - 3, most), Ok(most));
            assert_eq!(read(last - 2, most), Ok(-most));
            assert_eq!(read(last, most), Ok(-most - 1));
            for number in [last - 1, last + 1, last + 2, last + 100] {
                assert_eq!(read(number, most), Err(Error::Value("mb_qp_delta")));
            }
        }
    }

    #[test]
    fn levels_are_not_larger_than_any_may_be() {
        let read = |size: usize| {
            let write = |writer: &mut Writer| {
                for place in 0..=size {
                    writer.toss(place < size);
                }
                for _ in 0..size {
                    writer.toss(true);
                }
            };
            read_back(write, |all| {
                let rest = all.rest(0, 14, "coeff_abs_level_minus1");
                assert_eq!(all.check(), Ok(()));
                rest
            })
        };
        for size in 0..15 {
            assert_eq!(read(size), Ok(2_i32.shl(size) - 2));
        }
        // With 8 bits, no level is over 2^15.
        assert_eq!(read(15), Err(Error::Value("coeff_abs_level_minus1")));
    }
}
