//! How likely each value of a symbol is, which adapts to the values that come (section 8.2).

use core::ops::Shr;

use super::starts::{COEFFICIENTS, MODES, PALETTES, VECTORS};

/// What a limit is that no value can be over.
const WHOLE: u16 = 32768;

/// How likely each of the `N` values of a symbol is.
#[derive(Clone, Copy, Debug)]
pub(super) struct Cdf<const N: usize> {
    /// How likely this value or a lower one is, in parts of 32768. The last limit is that number itself.
    limits: [u16; N],

    /// How many values have come so far, up to 32. The first ones change the limits more than later ones.
    count: u16,
}

/// One that no value has come for yet.
pub(super) const fn cdf<const N: usize>(limits: [u16; N]) -> Cdf<N> {
    Cdf { limits, count: 0 }
}

impl<const N: usize> Cdf<N> {
    /// How likely it is that a value is higher than this one, in parts of 32768.
    pub(super) fn above(&self, value: usize) -> u16 {
        WHOLE - self.limits[value]
    }

    /// How likely this very value is.
    pub(super) fn only(&self, value: usize) -> u16 {
        let below = value.checked_sub(1).map_or(0, |below| self.limits[below]);
        self.limits[value] - below
    }

    /// Makes a value more likely, as it has come.
    pub(super) fn adapt(&mut self, value: usize) {
        let kinds = if N > 3 { 2 } else { 1 };
        let rate = 3 + u32::from(self.count > 15) + u32::from(self.count > 31) + kinds;
        for (at, limit) in self.limits.iter_mut().take(N - 1).enumerate() {
            if at < value {
                *limit -= limit.shr(rate);
            } else {
                *limit += (WHOLE - *limit).shr(rate);
            }
        }
        self.count += u16::from(self.count < 32);
    }
}

/// How likely the values of all symbols are.
#[derive(Clone, Debug)]
pub(super) struct Cdfs {
    /// What blocks say about themselves.
    pub(super) modes: Modes,

    /// Offsets for motion within this frame.
    pub(super) copies: Vectors,

    /// The same for blocks with palettes.
    pub(super) palettes: Palettes,

    /// The values that blocks are made of.
    pub(super) coefficients: Coefficients,
}

impl Cdfs {
    /// Those of a frame that doesn't build on another one. `quantizer` is the index of its quantizer.
    pub(super) fn new(quantizer: u8) -> Self {
        let set = match quantizer {
            0..=20 => 0,
            21..=60 => 1,
            61..=120 => 2,
            _ => 3,
        };
        Self {
            modes: MODES,
            copies: VECTORS,
            palettes: PALETTES,
            coefficients: COEFFICIENTS[set].clone(),
        }
    }
}

/// Differences from predicted motion. Each component has separate probabilities, vertical first.
#[derive(Clone, Debug)]
pub(super) struct Vectors {
    /// Which components differ.
    pub(super) joint: Cdf<4>,

    /// Whether the difference is negative.
    pub(super) sign: [Cdf<2>; 2],

    /// How many bits specify the whole part.
    pub(super) class: [Cdf<11>; 2],

    /// The single bit for a magnitude of one or two.
    pub(super) small: [Cdf<2>; 2],

    /// Bits for larger differences, lowest first.
    pub(super) bits: [[Cdf<2>; 10]; 2],
}

/// How likely what blocks say about themselves is.
#[derive(Clone, Debug)]
pub(super) struct Modes {
    /// How brightness is predicted in a frame without references, by the kinds of modes above and to the left.
    pub(super) key_mode: [[Cdf<13>; 5]; 5],

    /// How color is predicted, by the mode of brightness, if it can't be predicted from brightness.
    pub(super) chroma_mode: [Cdf<13>; 13],

    /// The same if it can.
    pub(super) chroma_mode_or_luma: [Cdf<14>; 13],

    /// By how much a direction is turned, by the direction.
    pub(super) angle: [Cdf<7>; 8],

    /// In which direction each color plane goes with brightness.
    pub(super) luma_signs: Cdf<8>,

    /// How much a color plane goes with brightness, by the directions of both.
    pub(super) luma_share: [Cdf<16>; 6],

    /// Whether a block is a copy from elsewhere in the frame.
    pub(super) is_copy: Cdf<2>,

    /// How a block of 8x8 samples is cut.
    pub(super) partition_8: [Cdf<4>; 4],

    /// The same for 16x16, 32x32 and 64x64.
    pub(super) partition: [[Cdf<10>; 4]; 3],

    /// The same for 128x128.
    pub(super) partition_128: [Cdf<8>; 4],

    /// How often the transforms of a block that has at most 8 samples each way are cut.
    pub(super) transform_depth_8: [Cdf<2>; 3],

    /// The same for blocks of up to 16, 32 and 64.
    pub(super) transform_depth: [[Cdf<3>; 3]; 3],

    /// Whether a transform inside a block predicted by motion is cut.
    pub(super) is_split: [Cdf<2>; 21],

    /// Whether brightness is predicted by a filter, by the size of the block.
    pub(super) has_filter: [Cdf<2>; 22],

    /// By which one.
    pub(super) filter: Cdf<5>,

    /// To which segment a block belongs.
    pub(super) segment: [Cdf<8>; 3],

    /// Whether a block has no values.
    pub(super) is_empty: [Cdf<2>; 3],

    /// By how much the quantizer changes.
    pub(super) quantizer_change: Cdf<4>,

    /// By how much the strength of the loop filter changes, if it is one for all.
    pub(super) filter_change: Cdf<4>,

    /// The same for each of the four strengths.
    pub(super) filter_changes: [Cdf<4>; 4],

    /// The kind of a transform out of 7, by its size and the direction of the prediction.
    pub(super) transform_7: [[Cdf<7>; 13]; 2],

    /// The same out of 5.
    pub(super) transform_5: [[Cdf<5>; 13]; 3],

    /// Kind of transform after motion prediction, by the shorter side, with all sixteen choices.
    pub(super) transform_16: [Cdf<16>; 2],

    /// The same with twelve choices.
    pub(super) transform_12: Cdf<12>,

    /// The same with two choices.
    pub(super) transform_2: [Cdf<2>; 4],

    /// Whether a unit is restored if there is only the Wiener filter.
    pub(super) has_wiener: Cdf<2>,

    /// The same for the self-guided filter.
    pub(super) has_self_guided: Cdf<2>,

    /// How it is restored if there are both.
    pub(super) restorer: Cdf<3>,
}

/// How likely what blocks say about their palettes is.
#[derive(Clone, Debug)]
pub(super) struct Palettes {
    /// Whether there is one for brightness, by the size of the block and by how many of its neighbors have one.
    pub(super) has_luma: [[Cdf<2>; 3]; 7],

    /// Whether there is one for color, by whether there is one for brightness.
    pub(super) has_chroma: [Cdf<2>; 2],

    /// How many colors there are, for brightness and for color, by the size of the block.
    pub(super) size: [[Cdf<7>; 7]; 2],

    /// Which of 2 colors a sample has, for brightness and for color, by the samples around it.
    pub(super) color_2: [[Cdf<2>; 5]; 2],

    /// The same for 3 colors.
    pub(super) color_3: [[Cdf<3>; 5]; 2],

    /// The same for 4 colors.
    pub(super) color_4: [[Cdf<4>; 5]; 2],

    /// The same for 5 colors.
    pub(super) color_5: [[Cdf<5>; 5]; 2],

    /// The same for 6 colors.
    pub(super) color_6: [[Cdf<6>; 5]; 2],

    /// The same for 7 colors.
    pub(super) color_7: [[Cdf<7>; 5]; 2],

    /// The same for 8 colors.
    pub(super) color_8: [[Cdf<8>; 5]; 2],
}

/// How likely the values are that blocks are made of. Where there are 5 of something, it is by the size of the
/// transform, and where there are 2, brightness comes before color.
#[derive(Clone, Debug)]
pub(super) struct Coefficients {
    /// Whether all of them are 0.
    pub(super) is_zero: [[Cdf<2>; 13]; 5],

    /// About how many there are up to the last one that isn't 0, of 16. The second number is 1 for transforms that go
    /// only one way.
    pub(super) end_16: [[Cdf<5>; 2]; 2],

    /// The same of 32.
    pub(super) end_32: [[Cdf<6>; 2]; 2],

    /// The same of 64.
    pub(super) end_64: [[Cdf<7>; 2]; 2],

    /// The same of 128.
    pub(super) end_128: [[Cdf<8>; 2]; 2],

    /// The same of 256.
    pub(super) end_256: [[Cdf<9>; 2]; 2],

    /// The same of 512, for transforms that go both ways.
    pub(super) end_512: [Cdf<10>; 2],

    /// The same of 1024.
    pub(super) end_1024: [Cdf<11>; 2],

    /// Whether the last one is in the second half of those that it can be then.
    pub(super) is_later: [[[Cdf<2>; 9]; 2]; 5],

    /// Whether the first one is below 0.
    pub(super) is_negative: [[Cdf<2>; 3]; 2],

    /// How large the last one is: 1, 2 or more.
    pub(super) last: [[[Cdf<3>; 4]; 2]; 5],

    /// How large each other one is: 0, 1, 2 or more.
    pub(super) level: [[[Cdf<4>; 42]; 2]; 5],

    /// How much more it is.
    pub(super) more: [[[Cdf<4>; 21]; 2]; 5],
}
