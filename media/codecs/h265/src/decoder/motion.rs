//! Spatial and temporal motion predictors (8.5.3.2.2 through 8.5.3.2.9).

use media_picture::Sample;

use super::Block;
use super::buffer::Identity;
use super::inter::Part;
use super::map::{Motion, Vector};
use super::tree::Trees;
use crate::Prediction;

/// Rescale a short-term displacement by the ratio of picture distances.
/// The signed product rounds ties towards zero before clipping.
fn scale(mv: [i16; 2], from: i32, source: Identity, to: i32, target: Identity) -> Option<[i16; 2]> {
    if source.long != target.long {
        return None;
    }
    let td = from.saturating_sub(source.poc);
    let tb = to.saturating_sub(target.poc);
    if source.long || td == tb {
        return Some(mv);
    }
    if td == 0 {
        return None;
    }
    let td = td.clamp(-128, 127);
    let tb = tb.clamp(-128, 127);
    let tx = (16384 + (td.abs() >> 1)) / td;
    let factor = ((tb * tx + 32) >> 6).clamp(-4096, 4095);
    Some(mv.map(|v| {
        let product = i32::from(v) * factor;
        let scaled = product.signum() * ((product.abs() + 127) >> 8);
        i16::try_from(scaled.clamp(-32768, 32767)).expect("clipped vector")
    }))
}

/// Neighboring predictions in candidate order. A is the left edge and
/// B the upper edge. Missing or intra neighbors have no vectors.
struct Adjacent {
    /// Below-left, then left.
    left: [Motion; 2],

    /// Above-right, above, then above-left.
    above: [Motion; 3],
}

impl<S: Sample> Trees<'_, '_, '_, S> {
    fn adjacent(&self, part: Part, merge: bool) -> Adjacent {
        let Part { x, y, w, h } = part;
        let s = self.sets.sequence;
        let level = self.sets.picture.log2_parallel_merge;
        let current = self.map.tree(x, y);
        let neighbor = |nx: usize, ny: usize| {
            if nx >= s.width as usize
                || ny >= s.height as usize
                || (merge && (x >> level, y >> level) == (nx >> level, ny >> level))
                || !current.same(*self.map.tree(nx, ny))
            {
                return [None; 2];
            }

            // Only preceding partitions have a motion entry. This also
            // excludes the lower left while decoding the upper right.
            self.map.motion(nx, ny)
        };
        let left = x.wrapping_sub(1);
        let above = y.wrapping_sub(1);
        Adjacent {
            left: [neighbor(left, y + h), neighbor(left, y + h - 1)],
            above: [
                neighbor(x + w, above),
                neighbor(x + w - 1, above),
                neighbor(left, above),
            ],
        }
    }

    /// Derived candidate for a specific list and reference. Try the
    /// lower-right point in the same CTB row, then the block center.
    fn temporal(
        &self,
        part: Part,
        prediction: &Prediction,
        list: usize,
        target: Identity,
    ) -> Option<[i16; 2]> {
        let (source_list, index) = prediction.collocated?;
        let source_list = usize::from(source_list);
        let slot = self.lists.slots[source_list][usize::from(index)];
        let picture = &self.lists.pictures[usize::from(slot)];
        if picture.field.is_empty() {
            return None;
        }
        let s = self.sets.sequence;
        let width = s.width as usize;
        let preferred = if self.lists.low_delay {
            list
        } else {
            1 - source_list
        };
        let lookup = |x: usize, y: usize| {
            let motion = picture.field[(y >> 4) * width.div_ceil(16) + (x >> 4)];
            let vector = motion[preferred].or(motion[1 - preferred])?;
            let source = picture.origins[usize::from(vector.slot)];
            scale(vector.mv, picture.id.poc, source, self.lists.poc, target)
        };
        let Part { x, y, w, h } = part;
        if (y >> self.map.log) == ((y + h) >> self.map.log)
            && x + w < width
            && y + h < s.height as usize
            && let Some(mv) = lookup(x + w, y + h)
        {
            return Some(mv);
        }
        lookup(x + w / 2, y + h / 2)
    }

    /// Gather at most two distinct spatial candidates. The existence
    /// of any inter prediction on the left controls scaling on top.
    pub(super) fn predictor(
        &self,
        part: Part,
        prediction: &Prediction,
        list: usize,
        slot: u8,
        second: bool,
    ) -> [i16; 2] {
        let neighbors = self.adjacent(part, false);
        let target = self.lists.pictures[usize::from(slot)].id;
        let find = |edge: &[Motion], scaled: bool| {
            for motion in edge {
                for v in [motion[list], motion[1 - list]].into_iter().flatten() {
                    if v.slot == slot {
                        return Some(v.mv);
                    }
                    if scaled {
                        let source = self.lists.pictures[usize::from(v.slot)].id;
                        if let Some(mv) =
                            scale(v.mv, self.lists.poc, source, self.lists.poc, target)
                        {
                            return Some(mv);
                        }
                    }
                }
            }
            None
        };
        let direct = find(&neighbors.above, false);
        let (a, b) = if neighbors.left.iter().all(|&m| m == [None; 2]) {
            (direct, find(&neighbors.above, true))
        } else {
            (
                find(&neighbors.left, false).or_else(|| find(&neighbors.left, true)),
                direct,
            )
        };
        let mut candidates = [a, b.filter(|&v| Some(v) != a)].into_iter().flatten();
        let first = candidates.next();
        if !second && let Some(v) = first {
            return v;
        }
        if second && let Some(v) = candidates.next() {
            return v;
        }
        if second && first.is_none() {
            return [0; 2];
        }
        self.temporal(part, prediction, list, target)
            .unwrap_or([0; 2])
    }

    /// Spatial candidates, then the collocated pair. Comparison uses
    /// reference *indices* here, even for repeated lists with weights.
    pub(super) fn merge(
        &self,
        area: Block,
        part: Part,
        prediction: &Prediction,
        wanted: usize,
    ) -> Motion {
        let part = if area.log == 3 && self.sets.picture.log2_parallel_merge > 2 {
            Part::from(area)
        } else {
            part
        };
        let Adjacent {
            left: [a0, mut a1],
            above: [b0, mut b1, b2],
        } = self.adjacent(part, true);
        if part.h == area.side() && part.x != area.x {
            a1 = [None; 2];
        }
        if part.w == area.side() && part.y != area.y {
            b1 = [None; 2];
        }
        let mut entries = [[None; 2]; 5];
        let mut n = 0;
        for (motion, unique) in [
            (a1, true),
            (b1, b1 != a1),
            (b0, b0 != b1),
            (a0, a0 != a1),
            (b2, b2 != a1 && b2 != b1),
        ] {
            if unique && motion != [None; 2] {
                entries[n] = motion;
                n += 1;
                if n == 4 {
                    break;
                }
            }
        }
        if wanted < n {
            return entries[wanted];
        }
        let bi = prediction.active[1] > 0;
        let mut pair = [None; 2];
        for (list, entry) in pair.iter_mut().enumerate().take(1 + usize::from(bi)) {
            let slot = self.lists.slots[list][0];
            let target = self.lists.pictures[usize::from(slot)].id;
            if let Some(mv) = self.temporal(part, prediction, list, target) {
                *entry = Some(Vector { mv, index: 0, slot });
            }
        }
        if pair != [None; 2] {
            if n == wanted {
                return pair;
            }
            entries[n] = pair;
            n += 1;
        }
        if bi {
            // Table 8-7 pairs each new candidate with all earlier ones,
            // in both directions. Generated pairs never seed more pairs.
            let original = n;
            for i in 1..original {
                for j in 0..i {
                    for (a, b) in [(j, i), (i, j)] {
                        if let (Some(left), Some(right)) = (entries[a][0], entries[b][1])
                            && (left.slot != right.slot || left.mv != right.mv)
                        {
                            if n == wanted {
                                return [Some(left), Some(right)];
                            }
                            n += 1;
                        }
                    }
                }
            }
        }
        let [l0, l1] = prediction.active;
        let count = if bi { l0.min(l1) } else { l0 };
        let zero = wanted - n;
        let index = if zero < usize::from(count) {
            zero.to_le_bytes()[0]
        } else {
            0
        };
        core::array::from_fn(|list| {
            (list == 0 || bi).then(|| Vector {
                mv: [0, 0],
                index,
                slot: self.lists.slots[list][usize::from(index)],
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporal_scaling_rounds_ties_inward_and_checks_long_term_identity() {
        let short = Identity {
            poc: 0,
            long: false,
        };
        let long = Identity { poc: 7, long: true };
        assert_eq!(scale([-3, 3], 2, short, 1, short), Some([-1, 1]));
        assert_eq!(scale([-3, 3], 2, short, -1, short), Some([1, -1]));
        assert_eq!(
            scale([10000, -10000], 1, short, 120, short),
            Some([32767, -32768])
        );
        assert_eq!(scale([2, 3], 1, short, 4, long), None);
        assert_eq!(scale([2, 3], 1, long, 4, long), Some([2, 3]));
    }
}
