//! How the squares of a frame are restored (sections 5.11.57 and 5.11.58).

use alloc::vec;
use alloc::vec::Vec;
use core::array;
use core::ops::Range;

use crate::frame::{Frame, Restorer};
use crate::tile::cdfs::Modes;
use crate::tile::symbols::Symbols;

/// How a square of a plane is restored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unit {
    /// By the Wiener filter with these three weights from the outside in, for columns and for rows (`LrWiener`).
    Wiener([[i8; 3]; 2]),

    /// By the self-guided filter.
    SelfGuided {
        /// The number of its settings (`LrSgrSet`).
        set: u8,

        /// How much each of its two passes counts (`LrSgrXqd`).
        weights: [i8; 2],
    },
}

/// The squares of a plane.
#[derive(Debug)]
pub(super) struct Units {
    /// With what they are restored.
    restorer: Restorer,

    /// How many samples each has across and down.
    size: u32,

    /// How many there are next to each other.
    columns: u32,

    /// How many there are above each other.
    rows: u32,

    /// All of them row by row. `None` stands for those that are left as they are.
    pub(super) all: Vec<Option<Unit>>,
}

/// The last weights of a plane, near which the next ones likely are.
#[derive(Clone, Copy, Debug)]
pub(super) struct Last {
    /// Those of the Wiener filter (`RefLrWiener`).
    wiener: [[i8; 3]; 2],

    /// Those of the self-guided filter (`RefSgrXqd`).
    self_guided: [i8; 2],
}

/// What the weights of the Wiener filter can be, and how near they likely are to the last ones.
const TAPS: [(i8, i8, u32); 3] = [(-5, 10, 1), (-23, 8, 2), (-17, 46, 3)];

/// The same for the self-guided filter.
const WEIGHTS: [(i8, i8, u32); 2] = [(-96, 31, 4), (-32, 95, 4)];

impl Last {
    /// The weights that every tile starts with.
    pub(super) const START: Self = Self {
        wiener: [[3, -7, 15]; 2],
        self_guided: [-32, 31],
    };
}

/// Whether the settings with this number use the first and the second pass of the self-guided filter.
pub(super) const fn passes(set: u8) -> [bool; 2] {
    [set < 10 || set > 13, set < 14]
}

/// Reads a weight.
fn read_weight(symbols: &mut Symbols<'_>, last: &mut i8, range: (i8, i8, u32)) {
    let (lowest, highest, near) = range;
    let weight = symbols.near(lowest.into(), highest.into(), near, (*last).into());
    *last = i8::try_from(weight).unwrap_or_default();
}

impl Unit {
    /// Reads how a square of a plane is restored (`read_lr_unit`).
    fn read(
        symbols: &mut Symbols<'_>,
        cdfs: &mut Modes,
        restorer: Restorer,
        last: &mut Last,
        plane: usize,
    ) -> Option<Self> {
        let number = match restorer {
            Restorer::Any => symbols.next(&mut cdfs.restorer),
            Restorer::Wiener => symbols.next(&mut cdfs.has_wiener),
            Restorer::SelfGuided => 2 * symbols.next(&mut cdfs.has_self_guided),
        };
        match number {
            0 => None,
            1 => {
                let mut taps = last.wiener;
                for (taps, last) in taps.iter_mut().zip(&mut last.wiener) {
                    // Color planes have a smaller filter, which has no outer weight.
                    let first = usize::from(plane > 0);
                    taps[0] = 0;
                    for tap in first..3 {
                        read_weight(symbols, &mut last[tap], TAPS[tap]);
                        taps[tap] = last[tap];
                    }
                }
                Some(Self::Wiener(taps))
            }
            _ => {
                let set = symbols.byte(4);
                let [has_first, has_second] = passes(set);
                let [first, second] = &mut last.self_guided;
                if has_first {
                    read_weight(symbols, first, WEIGHTS[0]);
                } else {
                    *first = 0;
                }
                if has_second {
                    read_weight(symbols, second, WEIGHTS[1]);
                } else {
                    // The weights of both and of the picture itself are 128 together.
                    let (lowest, highest, _) = WEIGHTS[1];
                    let rest = (128 - i16::from(*first)).clamp(lowest.into(), highest.into());
                    *second = i8::try_from(rest).unwrap_or(highest);
                }
                Some(Self::SelfGuided {
                    set,
                    weights: last.self_guided,
                })
            }
        }
    }
}

impl Units {
    /// Those of each plane that is restored.
    pub(super) fn of(frame: &Frame) -> [Option<Self>; 3] {
        let layout = frame.sequence.layout;
        array::from_fn(|plane| {
            let restoration = frame.restoration?;
            let restorer = restoration.planes[plane]?;
            let size = if plane == 0 {
                restoration.unit_size
            } else {
                restoration.color_unit_size
            };
            let size = u32::from(size);
            let (across, down) = layout.step(plane);
            // What is left at the end is a part of the last square if it is less than half of one.
            let count = |length: u32| ((length + size / 2) / size).max(1);
            let columns = count(frame.size.width.div_ceil(across));
            let rows = count(frame.size.height.div_ceil(down));
            Some(Self {
                restorer,
                size,
                columns,
                rows,
                all: vec![None; (columns * rows) as usize],
            })
        })
    }

    /// Which squares of a row or column start in a part of the frame. That part is in units of 4 samples, of which each
    /// is `scale` samples of the plane, in parts of 8.
    fn inside(&self, part: &Range<u32>, scale: u32, count: u32) -> Range<u32> {
        let first = |at: u32| (at * scale).div_ceil(self.size * 8);
        first(part.start)..first(part.end).min(count)
    }

    /// Reads how the squares are restored that start in a superblock (`read_lr`).
    pub(super) fn read(
        &mut self,
        symbols: &mut Symbols<'_>,
        cdfs: &mut Modes,
        last: &mut Last,
        frame: &Frame,
        plane: usize,
        (rows, columns): (Range<u32>, Range<u32>),
    ) {
        let (across, down) = frame.sequence.layout.step(plane);
        // The squares are those of the picture after it was made wider, if it is.
        let widening = u32::from(frame.size.superres_denominator);
        let rows = self.inside(&rows, 4 / down * 8, self.rows);
        let columns = self.inside(&columns, 4 / across * widening, self.columns);
        for row in rows {
            for column in columns.clone() {
                let unit = Unit::read(symbols, cdfs, self.restorer, last, plane);
                self.all[(row * self.columns + column) as usize] = unit;
            }
        }
    }
}
