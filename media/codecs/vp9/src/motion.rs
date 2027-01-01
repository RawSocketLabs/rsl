//! Motion prediction and differences (sections 6.4.16, 6.4.18 to 6.4.20 and 6.5).

use crate::adapt::{Counts, Observed, chain, tree};
use crate::block::{Cell, Grid};
use crate::boolean::Boolean;
use crate::probabilities::Probabilities;
use crate::tables::NEIGHBORS;
use crate::{Error, Filter, Inter};

/// A displacement in eighths of a luma sample.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Vector {
    /// Rightward displacement.
    pub(super) x: i16,

    /// Downward displacement.
    pub(super) y: i16,
}

/// What the next coded picture can use from one cell of this picture.
#[derive(Clone, Copy, Default)]
pub(super) struct Saved {
    /// Logical reference identifiers, independent of picture slot numbers.
    refs: [u8; 2],

    /// Motion of the bottom right sub-block.
    vectors: [Vector; 2],
}

impl From<Cell> for Saved {
    fn from(cell: Cell) -> Self {
        Self {
            refs: cell.refs,
            vectors: cell.vectors.map(|v| v[3]),
        }
    }
}

impl Vector {
    /// Large displacements never use the eighth-sample bit.
    fn precise(self) -> bool {
        self.x.abs() < 64 && self.y.abs() < 64
    }

    fn lower(self, allowed: bool) -> Self {
        if allowed && self.precise() {
            self
        } else {
            Self {
                x: self.x / 2 * 2,
                y: self.y / 2 * 2,
            }
        }
    }

    /// Add the coded difference in a wider type before checking the result (section 7.4.13).
    fn plus(self, x: i32, y: i32) -> Result<Self, Error> {
        let check = |value: i32| {
            if (-16383..=16382).contains(&value) {
                Ok(i16::try_from(value).expect("14 bit magnitude"))
            } else {
                Err(Error::Value("motion vector"))
            }
        };
        Ok(Self {
            x: check(i32::from(self.x) + x)?,
            y: check(i32::from(self.y) + y)?,
        })
    }
}

/// Motion candidates in preference order. Keep at most two distinct vectors before clamping.
#[derive(Default)]
struct Candidates {
    /// Unfilled entries give zero motion.
    vectors: [Vector; 2],

    /// Number of entries found.
    len: usize,
}

impl Candidates {
    fn add(&mut self, v: Vector) {
        if self.len == 0 || (self.len == 1 && self.vectors[0] != v) {
            self.vectors[self.len] = v;
            self.len += 1;
        }
    }

    /// Consider a different reference in the same position, flipping a vector when the
    /// two reference directions differ. Duplicate testing precedes the direction change.
    fn other(&mut self, saved: Saved, wanted: u8, directions: [bool; 3]) {
        for i in 0..2 {
            let id = saved.refs[i];
            if id != 0 && id != wanted && (i == 0 || saved.vectors[0] != saved.vectors[1]) {
                let mut v = saved.vectors[i];
                if directions[usize::from(id - 1)] != directions[usize::from(wanted - 1)] {
                    v.x = -v.x;
                    v.y = -v.y;
                }
                self.add(v);
            }
        }
    }
}

/// Search locations shared by the two references and all sub-blocks of one prediction block.
pub(super) struct Search {
    /// Nearby cells in search order, paired with whether they are in the current column.
    neighbors: [Option<(Cell, bool)>; 8],

    /// Motion in the same position of the preceding coded frame, when available.
    previous: Option<Saved>,

    /// Lower and upper bounds in eighths, by axis, including the motion border.
    limits: [(i32, i32); 2],

    /// Last, golden and alternate, in prediction order.
    inter: Inter,

    /// Probability context for the mode, shared by all sub-blocks.
    context: usize,
}

impl Search {
    /// Rows can cross a tile boundary. Columns must stay in the same tile.
    pub(super) fn new(
        grid: &Grid,
        position: [usize; 2],
        size: [u8; 2],
        columns: core::ops::Range<usize>,
        previous: Option<Saved>,
        inter: Inter,
    ) -> Self {
        let [x, y] = position;
        let small = size[0].min(size[1]);
        let shape = (small / 4).ilog2() as usize * 3
            + usize::from(size[1] > size[0])
            + 2 * usize::from(size[0] > size[1]);
        let neighbors = NEIGHBORS[shape].map(|[dy, dx]| {
            let col = x.checked_add_signed(isize::from(dx))?;
            let row = y.checked_add_signed(isize::from(dy))?;
            (columns.contains(&col) && row < grid.rows).then(|| (grid.at(col, row), dx == 0))
        });
        let counter: u8 = neighbors[..2]
            .iter()
            .flatten()
            .map(|(c, _)| match c.luma[3] {
                10 | 11 => 0,
                12 => 3,
                13 => 1,
                _ => 9,
            })
            .sum();
        let context = match counter {
            6 => 0,
            3 => 1,
            0 => 2,
            1 | 4 => 3,
            2 => 4,
            9 | 10 | 12 => 5,
            18 => 6,
            _ => unreachable!("sum of two mode counters"),
        };
        let bounds = |start: usize, total: usize, side: u8| {
            let start = i32::try_from(start).expect("cell coordinate");
            let end = i32::try_from(total).expect("frame extent") - i32::from((side / 8).max(1));
            (-start * 64 - 128, (end - start) * 64 + 128)
        };
        let limits = [bounds(x, grid.cols, size[0]), bounds(y, grid.rows, size[1])];
        Self {
            neighbors,
            previous,
            limits,
            inter,
            context,
        }
    }

    fn find(&self, wanted: u8, sub: Option<usize>) -> [Vector; 2] {
        let mut found = Candidates::default();
        for (i, neighbor) in self.neighbors.iter().enumerate() {
            let Some((cell, same_column)) = neighbor else {
                continue;
            };
            if let Some(list) = cell.refs.iter().position(|&r| r == wanted) {
                let part = match sub {
                    Some(block) if i < 2 && *same_column => 2 + (block & 1),
                    Some(block) if i < 2 => 1 + (block & 2),
                    _ => 3,
                };
                found.add(cell.vectors[list][part]);
                if found.len == 2 {
                    break;
                }
            }
        }
        if let Some(prev) = self.previous
            && let Some(list) = prev.refs.iter().position(|&r| r == wanted)
        {
            found.add(prev.vectors[list]);
        }
        if found.len < 2 {
            let directions = self.inter.references.map(|r| r.is_forward);
            for &(cell, _) in self.neighbors.iter().flatten() {
                found.other(cell.into(), wanted, directions);
                if found.len == 2 {
                    break;
                }
            }
            if let Some(prev) = self.previous {
                found.other(prev, wanted, directions);
            }
        }
        let clamp = |v, (low, high)| {
            i16::try_from(i32::from(v).clamp(low, high)).expect("bounded motion vector")
        };
        found.vectors.map(|v| Vector {
            x: clamp(v.x, self.limits[0]),
            y: clamp(v.y, self.limits[1]),
        })
    }

    /// The neighbors inside the current 8 by 8 region take precedence over the outer ones.
    fn sub(&self, wanted: u8, part: usize, local: [Vector; 4]) -> [Vector; 2] {
        let outside = self.find(wanted, Some(part));
        let mut found = Candidates::default();
        match part {
            0 => return outside,
            1 | 2 => found.add(local[0]),
            _ => {
                for i in [2, 1, 0] {
                    found.add(local[i]);
                }
            }
        }
        for v in outside {
            found.add(v);
        }
        found.vectors
    }
}

/// Probabilities and counters used while reading one block's motion.
pub(super) struct Motion<'a> {
    /// Selected tables after the forward updates.
    pub(super) p: &'a Probabilities,

    /// Totals for backward adaptation.
    pub(super) counts: &'a mut Observed,
}

impl Motion<'_> {
    pub(super) fn read(
        &mut self,
        b: &mut Boolean<'_>,
        cell: &mut Cell,
        search: &Search,
        forced_skip: bool,
        filter_context: usize,
    ) -> Result<(), Error> {
        let inter = search.inter;
        let mut candidates = [[Vector::default(); 2]; 2];
        let lists = 1 + usize::from(cell.refs[1] != 0);
        for (i, dest) in candidates.iter_mut().enumerate().take(lists) {
            // The second clamp in section 6.5.12 has a wider border, so precision reduction
            // toward zero cannot take the result outside its range.
            *dest = search
                .find(cell.refs[i], None)
                .map(|v| v.lower(inter.is_precise));
        }
        let small = cell.size.contains(&4);
        if forced_skip && small {
            return Err(Error::Value("segment skip on a sub-block"));
        }
        let mut mode = if forced_skip || small {
            12
        } else {
            self.mode(b, search.context)?
        };
        cell.filter = Some(if let Some(filter) = inter.filter {
            filter
        } else {
            let id = chain(
                b,
                &self.p.filter[filter_context],
                &mut self.counts.filter[filter_context],
            )?;
            [Filter::Normal, Filter::Smooth, Filter::Sharp][usize::from(id)]
        });
        let dx = usize::from(cell.size[0].min(8) / 4);
        let dy = usize::from(cell.size[1].min(8) / 4);
        for y in (0..2).step_by(dy) {
            for x in (0..2).step_by(dx) {
                if small {
                    mode = self.mode(b, search.context)?;
                }
                let part = 2 * y + x;
                for (list, pair) in candidates.iter().enumerate().take(lists) {
                    let v = match mode {
                        10 | 11 => {
                            let index = usize::from(mode - 10);
                            if small {
                                search.sub(cell.refs[list], part, cell.vectors[list])[index]
                            } else {
                                pair[index]
                            }
                        }
                        12 => Vector::default(),
                        13 => self.difference(b, pair[0], inter.is_precise)?,
                        _ => unreachable!("inter mode"),
                    };
                    for j in y..y + dy {
                        cell.vectors[list][2 * j + x..][..dx].fill(v);
                    }
                }
                for j in y..y + dy {
                    cell.luma[2 * j + x..][..dx].fill(mode);
                }
            }
        }
        Ok(())
    }

    fn mode(&mut self, b: &mut Boolean<'_>, ctx: usize) -> Result<u8, Error> {
        let index = chain(b, &self.p.inter_mode[ctx], &mut self.counts.inter_mode[ctx])?;
        Ok([12, 10, 11, 13][usize::from(index)])
    }

    fn difference(
        &mut self,
        b: &mut Boolean<'_>,
        base: Vector,
        allowed: bool,
    ) -> Result<Vector, Error> {
        let precise = allowed && base.precise();
        let joint = chain(b, &self.p.joint, &mut self.counts.joint)?;
        let y = if joint & 2 != 0 {
            self.component(b, 0, precise)?
        } else {
            0
        };
        let x = if joint & 1 != 0 {
            self.component(b, 1, precise)?
        } else {
            0
        };
        base.plus(x, y)
    }

    fn component(&mut self, b: &mut Boolean<'_>, i: usize, precise: bool) -> Result<i32, Error> {
        const CLASS: [[i8; 2]; 10] = [
            [0, 1],
            [-1, 2],
            [3, 4],
            [-2, -3],
            [5, 6],
            [-4, -5],
            [-6, 7],
            [8, 9],
            [-7, -8],
            [-9, -10],
        ];
        let p = self.p;
        let n = &mut *self.counts;
        let negative = n.sign[i].read(b, p.sign[i])?;
        let class = tree(b, &CLASS, &p.class[i], &mut n.class[i])?;
        let (integer, fraction, last) = if class == 0 {
            let int = usize::from(n.small[i].read(b, p.small[i])?);
            let frac = chain(b, &p.small_fraction[i][int], &mut n.small_fraction[i][int])?;
            let hp = last_bit(b, precise, p.small_precise[i], &mut n.small_precise[i])?;
            (i32::from(int != 0), frac, hp)
        } else {
            let mut int = 1 << class;
            for bit in 0..usize::from(class) {
                int |= i32::from(n.bits[i][bit].read(b, p.bits[i][bit])?) << bit;
            }
            let frac = chain(b, &p.fraction[i], &mut n.fraction[i])?;
            let hp = last_bit(b, precise, p.precise[i], &mut n.precise[i])?;
            (int, frac, hp)
        };
        let magnitude = integer * 8 + i32::from(fraction) * 2 + i32::from(last) + 1;
        Ok(if negative { -magnitude } else { magnitude })
    }
}

fn last_bit(b: &mut Boolean<'_>, precise: bool, p: u8, counts: &mut Counts) -> Result<bool, Error> {
    if precise {
        counts.read(b, p)
    } else {
        counts.record(true);
        Ok(true)
    }
}
