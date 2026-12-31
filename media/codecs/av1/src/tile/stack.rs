//! Motion vector candidates, including the contexts for choosing among them (section 7.10.2).

use core::array;
use core::ops::Shr;

use super::block::Block;
use super::motion::{Method, Motion, NONE, Precision, Selection, Vector};
use super::{Pixel, Tile};
use crate::{Error, Frame, Inter, MotionKind};

/// Weight added to immediate matches (`REF_CAT_LEVEL`).
const CLOSE: u32 = 640;

/// A prediction and the sum of weights of its occurrences.
#[derive(Clone, Copy)]
struct Candidate {
    /// One displacement per reference, zero for an unused list.
    vectors: [Vector; 2],

    /// Total support from spatial and temporal neighbors.
    weight: u32,
}

/// Distinct predictions and the contexts for selecting one (`RefStackMv`).
pub(super) struct Stack {
    /// Numbers of the references sought.
    pub(super) references: [u8; 2],

    /// Global motion at the current block.
    pub(super) global: [Vector; 2],

    /// Whether global candidates must be evaluated at this block instead of the neighbor.
    warped: [bool; 2],

    /// Smallest permitted displacement.
    pub(super) precision: Precision,

    /// Ranked matches followed by any supplemental predictions.
    entries: [Candidate; 8],

    /// Only explicit candidates count for the choice of index (`NumMvFound`).
    count: usize,

    /// Whether a spatial match coded a new displacement.
    has_new: bool,

    /// Context for coding a difference, derived before supplemental candidates.
    pub(super) new: usize,

    /// Context for using global motion.
    pub(super) zero: usize,

    /// Context for choosing between the first and later spatial matches.
    pub(super) near: usize,
}

impl Stack {
    fn new(references: [u8; 2], precision: Precision) -> Self {
        Self {
            references,
            global: [Vector::ZERO; 2],
            warped: [false; 2],
            precision,
            entries: [Candidate {
                vectors: [Vector::ZERO; 2],
                weight: 0,
            }; 8],
            count: 0,
            has_new: false,
            new: 0,
            zero: 0,
            near: 0,
        }
    }

    /// Starts a search for motion from other frames.
    fn inter(frame: &Frame, inter: &Inter, block: &Block, references: [u8; 2]) -> Self {
        let precision = if frame.has_integer_motion {
            Precision::Whole
        } else if inter.is_precise {
            Precision::Eighth
        } else {
            Precision::Quarter
        };
        let mut stack = Self::new(references, precision);
        for (i, reference) in references.into_iter().enumerate() {
            if reference != NONE {
                let motion = inter.motion[usize::from(reference - 1)];
                stack.global[i] = global(&motion, block, precision);
                stack.warped[i] = motion.kind > MotionKind::Shift;
            }
        }
        stack
    }

    pub(super) fn add(&mut self, vectors: [Vector; 2], weight: u32) {
        if let Some(entry) = self.entries[..self.count]
            .iter_mut()
            .find(|e| e.vectors == vectors)
        {
            entry.weight += weight;
        } else if let Some(entry) = self.entries.get_mut(self.count) {
            *entry = Candidate { vectors, weight };
            self.count += 1;
        }
    }

    /// A single reference can match either entry of a pair. Pairs must match in order.
    fn spatial(&mut self, neighbor: &Block, weight: u32) -> bool {
        if !neighbor.is_inter() {
            return false;
        }
        let motion = neighbor.motion();
        let is_global = motion.selection == Selection::Global;
        let mut vectors = [Vector::ZERO; 2];
        if self.references[1] == NONE {
            let Some(index) = motion
                .references
                .iter()
                .position(|&r| r == self.references[0])
            else {
                return false;
            };
            vectors[0] = if is_global && self.warped[0] && neighbor.size.group() != 0 {
                self.global[0]
            } else {
                motion.vectors[index].lowered(self.precision)
            };
        } else if self.references == motion.references {
            vectors = array::from_fn(|i| {
                if is_global && self.warped[i] {
                    self.global[i]
                } else {
                    motion.vectors[i].lowered(self.precision)
                }
            });
        } else {
            return false;
        }
        self.has_new |= motion.selection.methods().contains(&Method::New);
        self.add(vectors, weight);
        true
    }

    /// The encoder uses 8×8 blocks with a single LAST reference. The
    /// first three matches are above, left and above-right. Every match
    /// spans two 4×4 units and contributes the same weight.
    pub(super) fn for_last(
        close: [Option<(Vector, bool)>; 3],
        further: [Option<Vector>; 5],
    ) -> Self {
        let mut stack = Self::new([1, NONE], Precision::Quarter);
        let mut new = false;
        for (vector, explicit) in close.into_iter().flatten() {
            stack.add([vector, Vector::ZERO], 4);
            new |= explicit;
        }
        let nearest = stack.promote();
        for vector in further.into_iter().flatten() {
            stack.add([vector, Vector::ZERO], 4);
        }

        // Every available side already matched at distance one.
        let sides = usize::from(close[0].is_some()) + usize::from(close[1].is_some());
        stack.rank(nearest, sides, sides, new);
        stack
    }

    /// With only LAST and identity global motion, a missing candidate
    /// defaults to zero. The encoder stays within the 16-sample margin.
    pub(super) fn first(&self) -> Vector {
        self.entries[0].vectors[0]
    }

    /// Context for declining a second candidate, when one is available.
    pub(super) fn second_context(&self) -> Option<usize> {
        (self.count > 1).then(|| self.later(0))
    }

    /// Extra support for neighbors touching the current block.
    fn promote(&mut self) -> usize {
        for entry in &mut self.entries[..self.count] {
            entry.weight += CLOSE;
        }
        self.count
    }

    /// Both groups are stable on ties, and the nearer group always comes first.
    fn rank(&mut self, nearest: usize, close: usize, total: usize, new: bool) {
        let (first, rest) = self.entries[..self.count].split_at_mut(nearest);
        for group in [first, rest] {
            group.sort_by_key(|entry| core::cmp::Reverse(entry.weight));
        }
        (self.new, self.near) = match close {
            0 => (total.min(1), total),
            1 => (3 - usize::from(new), 2 + total),
            _ => (5 - usize::from(new), 5),
        };
    }

    /// Context for using a later candidate (`DrlCtxStack`).
    fn later(&self, index: usize) -> usize {
        if self.entries[index].weight < CLOSE {
            2
        } else {
            usize::from(self.entries[index + 1].weight < CLOSE)
        }
    }
}

/// Displacement at the center of a block, calculated in 16 fractional bits (`setup_global_mv`).
fn global(motion: &crate::Motion, block: &Block, precision: Precision) -> Vector {
    let [tx, ty, xx, xy, yx, yy] = motion.params.map(i64::from);
    let vector = match motion.kind {
        MotionKind::Still => return Vector::ZERO,
        MotionKind::Shift => Vector {
            row: i16::try_from(tx.shr(13_u32))
                .expect("a translation has at most 10 magnitude bits"),
            column: i16::try_from(ty.shr(13_u32))
                .expect("a translation has at most 10 magnitude bits"),
        },
        MotionKind::Zoom | MotionKind::Affine => {
            let (width, height) = block.size.units();
            let x = i64::from(4 * block.column + 2 * width - 1);
            let y = i64::from(4 * block.row + 2 * height - 1);
            let round = |value: i64| {
                let unit = if precision == Precision::Eighth { 1 } else { 2 };
                let amount = (value.abs() + 4096 * unit) / (8192 * unit) * unit;
                i16::try_from((amount * value.signum()).clamp(-32767, 32767))
                    .expect("clipped motion")
            };
            Vector {
                row: round(yx * x + (yy - 65536) * y + ty),
                column: round((xx - 65536) * x + xy * y + tx),
            }
        }
    };
    vector.lowered(precision)
}

/// Up to two matching and two other displacements for one list (`RefIdMvs`, `RefDiffMvs`).
#[derive(Clone, Copy, Default)]
struct Extra {
    /// Matches for the requested reference.
    same: [Option<Vector>; 2],

    /// Alternatives with the sign adjusted for the direction of prediction.
    other: [Option<Vector>; 2],
}

impl Extra {
    fn add(&mut self, matches: bool, vector: Vector) {
        let list = if matches && self.same[1].is_none() {
            &mut self.same
        } else {
            &mut self.other
        };
        if let Some(place) = list.iter_mut().find(|v| v.is_none()) {
            *place = Some(vector);
        }
    }

    fn choices(self, fallback: Vector) -> [Vector; 2] {
        let mut both = self.same.into_iter().chain(self.other).flatten();
        array::from_fn(|_| both.next().unwrap_or(fallback))
    }
}

impl<S: Pixel> Tile<'_, S> {
    /// Above, left, above-right, temporal, above-left and the more distant lines, in that order.
    fn search(&self, block: &Block, stack: &mut Stack) {
        let (width, height) = block.size.units();
        let corner = |column, stack: &mut Stack| {
            block.row > self.rows.start
                && self.columns.contains(&column)
                && self
                    .state
                    .blocks
                    .written(block.row - 1, column)
                    .is_some_and(|b| stack.spatial(b, 4))
        };
        let mut above = self.scan(block, true, 1, stack);
        let mut left = self.scan(block, false, 1, stack);
        if width.max(height) <= 16 {
            above |= corner(block.column + width, stack);
        }
        let close = usize::from(above) + usize::from(left);
        let nearest = stack.promote();
        let new = stack.has_new;
        if let Some(inter) = self
            .frame
            .inter
            .as_ref()
            .filter(|inter| inter.has_projected_motion)
        {
            self.temporal(block, stack, inter);
        }
        if block.column > self.columns.start {
            above |= corner(block.column - 1, stack);
        }
        above |= self.scan(block, true, 3, stack);
        left |= self.scan(block, false, 3, stack);
        if height > 1 {
            above |= self.scan(block, true, 5, stack);
        }
        if width > 1 {
            left |= self.scan(block, false, 5, stack);
        }
        stack.rank(nearest, close, usize::from(above) + usize::from(left), new);
    }

    /// Copy predictions use the first nonzero vector of earlier copies.
    pub(super) fn nearby_copy(&self, block: &Block) -> Option<Vector> {
        let mut stack = Stack::new([0, NONE], Precision::Whole);
        self.search(block, &mut stack);
        let blocks = &self.state.blocks;
        stack.entries[..stack.count]
            .first()
            .map(|first| first.vectors[0].clamped(block, blocks.rows, blocks.columns))
    }

    /// Fills the first two places from partially matching neighbors or global motion (`extra_search`).
    fn extra(&self, block: &Block, inter: &Inter, stack: &mut Stack) {
        let (width, height) = block.size.units();
        let blocks = &self.state.blocks;
        let length = 16
            .min(width)
            .min(height)
            .min(blocks.rows - block.row)
            .min(blocks.columns - block.column);
        let mut lists = [Extra::default(); 2];
        let pair = stack.references[1] != NONE;
        let later = |r: u8| inter.references[usize::from(r - 1)].is_later;
        for above in [true, false] {
            if (above && block.row == self.rows.start)
                || (!above && block.column == self.columns.start)
            {
                continue;
            }
            let mut index = 0;
            while index < length && stack.count < 2 {
                let neighbor = if above {
                    blocks.get(block.row - 1, block.column + index)
                } else {
                    blocks.get(block.row + index, block.column - 1)
                };
                let (w, h) = neighbor.size.units();
                index += if above { w } else { h };
                let motion = neighbor.motion();
                for (r, vector) in core::iter::zip(motion.references, motion.vectors) {
                    if r == 0 || r == NONE {
                        continue;
                    }
                    let toward = |target| {
                        if later(r) == later(target) {
                            vector
                        } else {
                            Vector {
                                row: -vector.row,
                                column: -vector.column,
                            }
                        }
                    };
                    if pair {
                        for (list, target) in lists.iter_mut().zip(stack.references) {
                            list.add(r == target, toward(target));
                        }
                    } else {
                        let vector = toward(stack.references[0]);
                        if !stack.entries[..stack.count]
                            .iter()
                            .any(|entry| entry.vectors[0] == vector)
                        {
                            stack.add([vector, Vector::ZERO], 2);
                        }
                    }
                }
            }
        }
        if pair {
            let [a, b] = lists;
            let [x, y] = stack.global;
            let combined = core::iter::zip(a.choices(x), b.choices(y));
            for (first, second) in combined {
                let vectors = [first, second];
                if stack.count == 0 || stack.entries[0].vectors != vectors {
                    stack.entries[stack.count] = Candidate { vectors, weight: 2 };
                    stack.count += 1;
                    if stack.count == 2 {
                        return;
                    }
                }
            }

            // Both fallback entries may be identical.
            stack.entries[1] = Candidate {
                vectors: stack.entries[0].vectors,
                weight: 2,
            };
            stack.count = 2;
        } else {
            for entry in stack.entries.iter_mut().take(2).skip(stack.count) {
                entry.vectors = stack.global;
            }
        }
    }

    /// Selects motion for one or both references, then reads any coded differences.
    pub(super) fn vectors(
        &mut self,
        block: &Block,
        inter: &Inter,
        references: [u8; 2],
    ) -> Result<Motion, Error> {
        let mut stack = Stack::inter(self.frame, inter, block, references);
        self.search(block, &mut stack);
        if stack.count < 2 {
            self.extra(block, inter, &mut stack);
        }
        let segment = self.segment(block);
        let forced = segment.is_skipped || segment.is_global;
        let symbols = &mut self.symbols;
        let cdfs = &mut self.cdfs.inter;
        let pair = references[1] != NONE;
        let selection = if block.skip_mode {
            Selection::Nearest
        } else if forced {
            Selection::Global
        } else if pair {
            const CONTEXT: [[usize; 5]; 3] = [[0, 1, 1, 1, 1], [1, 2, 3, 4, 4], [4, 4, 5, 6, 7]];
            let context = CONTEXT[stack.near / 2][stack.new.min(4)];
            Selection::PAIRS[symbols.next(&mut cdfs.pair[context])]
        } else if !symbols.is(&mut cdfs.not_new[stack.new]) {
            Selection::New
        } else if !symbols.is(&mut cdfs.not_global[stack.zero]) {
            Selection::Global
        } else if symbols.is(&mut cdfs.not_nearest[stack.near]) {
            Selection::Near
        } else {
            Selection::Nearest
        };
        let methods = selection.methods();
        let has_near = methods.contains(&Method::Near);
        let mut index = usize::from(has_near);
        if selection == Selection::New || has_near {
            for _ in 0..2 {
                if stack.count <= index + 1 || !symbols.is(&mut cdfs.later[stack.later(index)]) {
                    break;
                }
                index += 1;
            }
        }
        let mut vectors = [Vector::ZERO; 2];
        let blocks = &self.state.blocks;
        for (i, &method) in methods.iter().enumerate().take(1 + usize::from(pair)) {
            let mut vector = if method == Method::Global {
                stack.global[i]
            } else {
                let first =
                    method == Method::Nearest || (method == Method::New && stack.count <= 1);
                let pos = if first { 0 } else { index };
                let v = stack.entries[pos].vectors[i];
                if pos < stack.count {
                    v.clamped(block, blocks.rows, blocks.columns)
                } else {
                    v
                }
            };
            if method == Method::New {
                vector = vector.read(symbols, &mut self.cdfs.motion, stack.precision)?;
            }
            if vector.row.unsigned_abs() >= 16384 || vector.column.unsigned_abs() >= 16384 {
                return Err(Error::Value("mv"));
            }
            vectors[i] = vector;
        }
        Ok(Motion {
            references,
            vectors,
            selection,
            ..Motion::INTRA
        })
    }
    /// Looks along a row above or a column to the left (`scan_row` and `scan_col`).
    fn scan(&self, block: &Block, above: bool, distance: u32, stack: &mut Stack) -> bool {
        let mut found = false;
        let (width, height) = block.size.units();
        let (across, along, length) = if above {
            (block.row, block.column, width)
        } else {
            (block.column, block.row, height)
        };
        let far = distance > 1;
        let offset = if far { distance - across % 2 } else { 1 };
        let Some(line) = across.checked_sub(offset) else {
            return false;
        };
        let start = if far { along | 1 } else { along };
        let step = if length >= 16 {
            4
        } else if far {
            2
        } else {
            1
        };
        let mut i = 0;
        while i < length.min(16) {
            let (row, column) = if above {
                (line, start + i)
            } else {
                (start + i, line)
            };
            if !self.rows.contains(&row) || !self.columns.contains(&column) {
                break;
            }
            let Some(neighbor) = self.state.blocks.written(row, column) else {
                break;
            };
            let (w, h) = neighbor.size.units();
            let size = if above { w } else { h };
            let count = size.min(length).max(step);
            found |= stack.spatial(neighbor, count * 2);
            i += count;
        }
        found
    }
}
