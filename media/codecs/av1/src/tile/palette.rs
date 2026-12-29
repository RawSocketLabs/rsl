//! Blocks of few colors, as in graphics and text (sections 5.11.46, 5.11.49 and 5.11.50).

use core::iter;
use core::ops::Shl;

use alloc::vec;
use alloc::vec::Vec;

use crate::tile::Tile;
use crate::tile::block::{Block, Mode, Palette};
use crate::tile::canvas::Pixel;
use crate::tile::cdfs::Palettes;
use crate::tile::symbols::Symbols;

/// The most colors of a palette.
const MOST: usize = 8;

/// The most samples that a block with a palette has across and down.
pub(super) const MOST_SIDE: u8 = 64;

/// The same as an index.
const STRIDE: usize = MOST_SIDE as usize;

/// Colors in a rising order.
struct Colors {
    list: [u16; 2 * MOST],

    count: usize,
}

impl Colors {
    /// Those of two palettes without the ones that are in both.
    fn merged(first: &[u16], second: &[u16]) -> Self {
        let mut colors = Self {
            list: [0; 2 * MOST],
            count: 0,
        };
        for &color in iter::chain(first, second) {
            colors.list[colors.count] = color;
            colors.count += 1;
        }
        colors.sort();
        let mut count = 0;
        for at in 0..colors.count {
            let color = colors.list[at];
            if count == 0 || colors.list[count - 1] != color {
                colors.list[count] = color;
                count += 1;
            }
        }
        colors.count = count;
        colors
    }

    fn sort(&mut self) {
        self.list[..self.count].sort_unstable();
    }

    fn get(&self) -> &[u16] {
        &self.list[..self.count]
    }
}

/// Reads the colors of brightness or of the first color plane. `near` are those that the blocks around have, and
/// `least` is by how much each new one is higher than the last at least.
fn read_colors(
    symbols: &mut Symbols<'_>,
    near: &Colors,
    count: usize,
    bits: u32,
    least: u32,
) -> Colors {
    let mut colors = Colors {
        list: [0; 2 * MOST],
        count: 0,
    };
    for &color in near.get() {
        if colors.count == count {
            break;
        }
        if symbols.flag() {
            colors.list[colors.count] = color;
            colors.count += 1;
        }
    }
    if colors.count < count {
        let most = 1_u32.shl(bits) - 1;
        let mut color = symbols.short(bits);
        colors.list[colors.count] = color;
        colors.count += 1;
        if colors.count < count {
            let mut size = bits - 3 + symbols.bits(2);
            while colors.count < count {
                let next = u32::from(color) + symbols.bits(size) + least;
                color = u16::try_from(next.min(most)).unwrap_or(u16::MAX);
                colors.list[colors.count] = color;
                colors.count += 1;
                // There are only so many higher ones left. No number needs more bits than that.
                let left = (most + 1 - u32::from(color)).saturating_sub(least);
                size = size.min(left.max(1).next_power_of_two().ilog2());
            }
        }
        colors.sort();
    }
    colors
}

/// Reads the colors of the second color plane, which are in no order.
fn read_second_colors(symbols: &mut Symbols<'_>, count: usize, bits: u32) -> Colors {
    let mut colors = Colors {
        list: [0; 2 * MOST],
        count,
    };
    let list = &mut colors.list[..count];
    if symbols.flag() {
        let size = bits - 4 + symbols.bits(2);
        let whole = 1_u32.shl(bits);
        let mut color = symbols.bits(bits);
        for (number, to) in list.iter_mut().enumerate() {
            if number > 0 {
                let step = symbols.bits(size);
                if step > 0 && symbols.flag() {
                    color += whole - step;
                } else {
                    color += step;
                }
                color %= whole;
            }
            *to = u16::try_from(color).unwrap_or(u16::MAX);
        }
    } else {
        for to in list {
            *to = symbols.short(bits);
        }
    }
    colors
}

impl<S: Pixel> Tile<'_, S> {
    /// Reads the palettes of a block, of which `above` and `left` are the neighbors (`palette_mode_info`).
    pub(super) fn read_palettes(
        &mut self,
        block: &mut Block,
        above: Option<&Block>,
        left: Option<&Block>,
    ) {
        let bits = u32::from(self.frame.sequence.bits);
        let (across, down) = block.size.logs();
        let size = usize::from(across + down - 2);
        // Every 64 rows none from above are used, so that decoders don't have to keep them for the width of the frame.
        let near_above = above.filter(|_| !block.row.is_multiple_of(16));
        let cdfs = &mut self.cdfs.palettes;

        if block.mode == Mode::Dc {
            let context = iter::chain(above, left)
                .filter(|near| near.palettes[0].count > 0)
                .count();
            if self.symbols.is(&mut cdfs.has_luma[size][context]) {
                let count = self.symbols.next(&mut cdfs.size[0][size]) + 2;
                let near = self.state.blocks.near_colors(0, near_above, left);
                let colors = read_colors(&mut self.symbols, &near, count, bits, 1);
                block.palettes[0] = self.state.blocks.add_palette(&colors);
            }
        }
        if block.chroma.is_some_and(|chroma| chroma.mode == Mode::Dc) {
            let context = usize::from(block.palettes[0].count > 0);
            if self.symbols.is(&mut cdfs.has_chroma[context]) {
                let count = self.symbols.next(&mut cdfs.size[1][size]) + 2;
                let near = self.state.blocks.near_colors(1, near_above, left);
                let colors = read_colors(&mut self.symbols, &near, count, bits, 0);
                block.palettes[1] = self.state.blocks.add_palette(&colors);
                let colors = read_second_colors(&mut self.symbols, count, bits);
                self.state.blocks.add_palette(&colors);
            }
        }
    }

    /// Reads which color each sample of a block has (`palette_tokens`).
    pub(super) fn read_indexes(&mut self, block: &Block) {
        let blocks = &self.state.blocks;
        let (width, height) = block.size.units();
        let inside = (
            width.min(blocks.columns - block.column),
            height.min(blocks.rows - block.row),
        );
        for (kind, palette) in block.palettes.iter().enumerate() {
            if palette.count == 0 {
                continue;
            }
            let (across, down) = self.frame.sequence.layout.step(kind);
            // Color planes have no blocks of less than 4 samples.
            let size = |units: u32, step| {
                let size = 4 * units / step;
                if size < 4 { size + 2 } else { size }
            };
            let map = Map {
                width: size(width, across) as usize,
                height: size(height, down) as usize,
                inside_width: size(inside.0, across) as usize,
                inside_height: size(inside.1, down) as usize,
                colors: usize::from(palette.count),
            };
            let to = &mut self.indexes[kind];
            map.read(&mut self.symbols, &mut self.cdfs.palettes, kind, to);
        }
    }
}

impl super::block::Blocks {
    /// The colors that the blocks above and to the left have (`get_palette_cache`).
    fn near_colors(&self, kind: usize, above: Option<&Block>, left: Option<&Block>) -> Colors {
        let of = |near: Option<&Block>| near.map_or(Palette::default(), |near| near.palettes[kind]);
        Colors::merged(self.palette(of(above)), self.palette(of(left)))
    }

    /// Keeps a palette for the blocks that come after it.
    fn add_palette(&mut self, colors: &Colors) -> Palette {
        let start = u32::try_from(self.colors.len()).unwrap_or(u32::MAX);
        self.colors.extend_from_slice(colors.get());
        Palette {
            start,
            count: colors.count.to_le_bytes()[0],
        }
    }
}

/// The size of a block in samples of a plane, and of the part of it that is in the frame.
struct Map {
    width: usize,

    height: usize,

    inside_width: usize,

    inside_height: usize,

    /// How many colors there are.
    colors: usize,
}

/// The colors that a sample likely has, as others around it have them, and which context they are.
struct Likely {
    /// The most likely ones, best first.
    order: [u8; 3],

    /// How many of them there are.
    count: usize,

    context: usize,
}

impl Likely {
    /// Looks at the samples to the left, above and between them (`get_palette_color_context`).
    fn new(left: Option<u8>, above: Option<u8>, corner: u8) -> Self {
        let (order, count, context) = match (left, above) {
            (Some(left), Some(above)) => match (left == above, above == corner, left == corner) {
                (true, true, _) => ([left, 0, 0], 1, 4),
                (true, false, _) => ([left, corner, 0], 2, 3),
                (_, true, _) => ([above, left, 0], 2, 2),
                (_, _, true) => ([left, above, 0], 2, 2),
                _ => ([left.min(above), left.max(above), corner], 3, 1),
            },
            (one, other) => ([one.or(other).unwrap_or_default(), 0, 0], 1, 0),
        };
        Self {
            order,
            count,
            context,
        }
    }

    /// The color with a number in the stream. After the likely ones come all others in their order.
    fn color(&self, number: usize) -> u8 {
        let likely = &self.order[..self.count];
        if let Some(&color) = likely.get(number) {
            return color;
        }
        let mut others = (0..).filter(|color| !likely.contains(color));
        others.nth(number - self.count).unwrap_or_default()
    }
}

impl Map {
    /// Reads the color of each sample, from one diagonal to the next.
    fn read(&self, symbols: &mut Symbols<'_>, cdfs: &mut Palettes, kind: usize, to: &mut Indexes) {
        let first = symbols.below(u32::try_from(self.colors).unwrap_or(1));
        to.set(0, 0, first.to_le_bytes()[0]);
        for diagonal in 1..self.inside_height + self.inside_width - 1 {
            let top = (diagonal + 1).saturating_sub(self.inside_width);
            let bottom = diagonal.min(self.inside_height - 1);
            for row in top..=bottom {
                let column = diagonal - row;
                let left = column.checked_sub(1).map(|column| to.get(row, column));
                let above = row.checked_sub(1).map(|row| to.get(row, column));
                let corner = if row > 0 && column > 0 {
                    to.get(row - 1, column - 1)
                } else {
                    0
                };
                let likely = Likely::new(left, above, corner);
                let context = likely.context;
                let number = match self.colors {
                    2 => symbols.next(&mut cdfs.color_2[kind][context]),
                    3 => symbols.next(&mut cdfs.color_3[kind][context]),
                    4 => symbols.next(&mut cdfs.color_4[kind][context]),
                    5 => symbols.next(&mut cdfs.color_5[kind][context]),
                    6 => symbols.next(&mut cdfs.color_6[kind][context]),
                    7 => symbols.next(&mut cdfs.color_7[kind][context]),
                    _ => symbols.next(&mut cdfs.color_8[kind][context]),
                };
                to.set(row, column, likely.color(number));
            }
        }

        // The last ones are repeated outside of the frame.
        for row in 0..self.inside_height {
            let last = to.get(row, self.inside_width - 1);
            for column in self.inside_width..self.width {
                to.set(row, column, last);
            }
        }
        for row in self.inside_height..self.height {
            for column in 0..self.width {
                to.set(row, column, to.get(self.inside_height - 1, column));
            }
        }
    }
}

/// Which color of its palette each sample of a block has (`ColorMapY` and `ColorMapUV`).
#[derive(Debug)]
pub(super) struct Indexes(Vec<u8>);

impl Indexes {
    pub(super) fn new() -> Self {
        Self(vec![0; STRIDE * STRIDE])
    }

    pub(super) fn get(&self, row: usize, column: usize) -> u8 {
        self.0[row * STRIDE + column]
    }

    fn set(&mut self, row: usize, column: usize, index: u8) {
        self.0[row * STRIDE + column] = index;
    }
}
