//! Deblocking at transform and prediction boundaries (8.7.2).

use media_picture::{Frame, Sample};

use super::map::{Map, Motion, Vector};
use super::quantizer::chroma_qp;
use super::tree::sample;
use crate::Resolved;

// Table 8-12, before bit depth scaling.
const BETA: [u8; 52] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
    20, 22, 24, 26, 28, 30, 32, 34, 36, 38, 40, 42, 44, 46, 48, 50, 52, 54, 56, 58, 60, 62, 64,
];
const TC: [u8; 54] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3,
    3, 3, 3, 4, 4, 4, 5, 5, 6, 6, 7, 8, 9, 10, 11, 13, 14, 16, 18, 20, 22, 24,
];

/// A four-sample section of one edge. P is left or above, Q right or
/// below. Offsets and permission to cross slices come from Q.
struct Edge {
    /// Index of the first sample on side Q.
    at: usize,

    /// Increment along the edge.
    along: usize,

    /// Increment across it, from P to Q.
    step: usize,

    /// Whether the P samples are protected against filtering.
    keep_p: bool,

    /// Whether the Q samples are protected against filtering.
    keep_q: bool,

    /// Largest sample of this component.
    max: i32,

    /// Clipping threshold after bit depth scaling.
    tc: i32,
}

pub(super) fn apply<S: Sample>(frame: &mut Frame<S>, sets: &Resolved<'_>, map: &Map) {
    if map.trees.iter().all(|ctb| ctb.deblock.is_none()) {
        return;
    }
    let layout = sets.sequence.layout;
    for c in 0..layout.planes() {
        let (sx, sy) = layout.step(c);
        let (sx, sy) = (sx as usize, sy as usize);
        let width = sets.sequence.width as usize / sx;
        let height = sets.sequence.height as usize / sy;
        let depth = frame.format().bits(c);
        let plane = frame.stored_mut(c);
        let stride = plane.stride();
        let data = plane.into_samples();
        for vertical in [true, false] {
            let (across, along, step, advance) = if vertical {
                (width, height, 1, stride)
            } else {
                (height, width, stride, 1)
            };
            for boundary in (8..across).step_by(8) {
                for section in (0..along).step_by(4) {
                    let (x, y) = if vertical {
                        (boundary, section)
                    } else {
                        (section, boundary)
                    };
                    let (qx, qy) = (x * sx, y * sy);
                    let (px, py) = if vertical { (qx - 1, qy) } else { (qx, qy - 1) };
                    let after = map.cell(qx, qy);
                    let position = if vertical { qx } else { qy };
                    let boundary = position.is_multiple_of(1 << after.transform);
                    let a = map.motion(px, py);
                    let b = map.motion(qx, qy);
                    let intra = a == [None; 2] || b == [None; 2];
                    if (intra && !boundary) || (!intra && c != 0) {
                        continue;
                    }
                    let right = map.tree(qx, qy);
                    let Some([beta_offset, tc_offset]) = right.deblock else {
                        continue;
                    };
                    let left = map.tree(px, py);
                    if (left.tile != right.tile && !sets.picture.filter_across_tiles)
                        || (left.slice != right.slice && !right.across)
                    {
                        continue;
                    }
                    let before = map.cell(px, py);
                    if before.protected && after.protected {
                        continue;
                    }
                    // Within a prediction block the motion is identical.
                    // Only an edge between transforms can then contribute.
                    if !(intra || (boundary && (after.coded || before.coded)) || motion_edge(a, b))
                    {
                        continue;
                    }
                    let average = (after.qp + before.qp + 1) >> 1;
                    let qp = if c == 0 {
                        average
                    } else {
                        chroma_qp(layout, average + sets.picture.chroma_qp[c - 1])
                    };

                    // Strength two adds two to the tC table index.
                    let index = (qp + 2 * i8::from(intra) + 2 * tc_offset)
                        .clamp(0, 53)
                        .cast_unsigned();
                    let tc = i32::from(TC[usize::from(index)]) << (depth - 8);
                    if tc == 0 {
                        continue;
                    }
                    let edge = Edge {
                        at: y * stride + x,
                        along: advance,
                        step,
                        keep_p: before.protected,
                        keep_q: after.protected,
                        max: (1 << depth) - 1,
                        tc,
                    };
                    if c == 0 {
                        let index = (qp + 2 * beta_offset).clamp(0, 51).cast_unsigned();
                        edge.luma(data, i32::from(BETA[usize::from(index)]) << (depth - 8));
                    } else {
                        edge.chroma(data);
                    }
                }
            }
        }
    }
}

/// Compare reference pictures independently of list order. When both
/// lists use the same picture, either pairing can avoid filtering.
fn motion_edge([a, b]: Motion, [c, d]: Motion) -> bool {
    fn close(left: Option<Vector>, right: Option<Vector>) -> bool {
        match (left, right) {
            (None, None) => true,
            (Some(x), Some(y)) => {
                x.slot == y.slot && x.mv[0].abs_diff(y.mv[0]) < 4 && x.mv[1].abs_diff(y.mv[1]) < 4
            }
            _ => false,
        }
    }
    !((close(a, c) && close(b, d)) || (close(a, d) && close(b, c)))
}

impl Edge {
    fn luma<S: Sample>(&self, data: &mut [S], beta: i32) {
        let step = self.step;
        let tc = self.tc;
        let read = |at: usize| -> [i32; 8] {
            core::array::from_fn(|i| i32::from(Into::<u16>::into(data[at - 4 * step + i * step])))
        };
        let check = |[p3, p2, p1, p0, q0, q1, q2, q3]: [i32; 8]| {
            let dp = (p2 - 2 * p1 + p0).abs();
            let dq = (q2 - 2 * q1 + q0).abs();
            let strong = 2 * (dp + dq) < (beta >> 2)
                && (p3 - p0).abs() + (q0 - q3).abs() < (beta >> 3)
                && (p0 - q0).abs() < ((5 * tc + 1) >> 1);
            (dp, dq, strong)
        };
        let first = read(self.at);
        let last = read(self.at + 3 * self.along);
        let (p0, q0, s0) = check(first);
        let (p3, q3, s3) = check(last);
        let dp = p0 + p3;
        let dq = q0 + q3;
        if dp + dq >= beta {
            return;
        }
        let second = (beta + (beta >> 1)) >> 3;
        let lines = [
            first,
            read(self.at + self.along),
            read(self.at + 2 * self.along),
            last,
        ];
        for (i, values) in lines.into_iter().enumerate() {
            let at = self.at + i * self.along;
            let [p3, p2, p1, p0, q0, q1, q2, q3] = values;
            if s0 && s3 {
                if !self.keep_p {
                    let filtered = strong([p0, p1, p2, p3], q0, q1, tc);
                    for (j, v) in filtered.into_iter().enumerate() {
                        data[at - (j + 1) * step] = sample(v.cast_unsigned());
                    }
                }
                if !self.keep_q {
                    let filtered = strong([q0, q1, q2, q3], p0, p1, tc);
                    for (j, v) in filtered.into_iter().enumerate() {
                        data[at + j * step] = sample(v.cast_unsigned());
                    }
                }
            } else {
                let delta = (9 * (q0 - p0) - 3 * (q1 - p1) + 8) >> 4;
                if delta.abs() >= 10 * tc {
                    continue;
                }
                let delta = delta.clamp(-tc, tc);
                let half = tc >> 1;
                if !self.keep_p {
                    data[at - step] = self.clip(p0 + delta);
                    if dp < second {
                        let adjust = (((p2 + p0 + 1) >> 1) - p1 + delta) >> 1;
                        data[at - 2 * step] = self.clip(p1 + adjust.clamp(-half, half));
                    }
                }
                if !self.keep_q {
                    data[at] = self.clip(q0 - delta);
                    if dq < second {
                        let adjust = (((q2 + q0 + 1) >> 1) - q1 - delta) >> 1;
                        data[at + step] = self.clip(q1 + adjust.clamp(-half, half));
                    }
                }
            }
        }
    }

    fn chroma<S: Sample>(&self, data: &mut [S]) {
        for i in 0..4 {
            let at = self.at + i * self.along;
            let v = |i: usize| i32::from(Into::<u16>::into(data[i]));
            let p0 = v(at - self.step);
            let q0 = v(at);
            let delta = (4 * (q0 - p0) + v(at - 2 * self.step) - v(at + self.step) + 4) >> 3;
            let delta = delta.clamp(-self.tc, self.tc);
            if !self.keep_p {
                data[at - self.step] = self.clip(p0 + delta);
            }
            if !self.keep_q {
                data[at] = self.clip(q0 - delta);
            }
        }
    }

    fn clip<S: Sample>(&self, value: i32) -> S {
        sample(value.clamp(0, self.max).cast_unsigned())
    }
}

/// Three samples on one side, using the original values on both sides.
fn strong([a, b, c, d]: [i32; 4], other: i32, next: i32, tc: i32) -> [i32; 3] {
    let clip = |value: i32, from: i32| value.clamp(from - 2 * tc, from + 2 * tc);
    [
        clip((c + 2 * b + 2 * a + 2 * other + next + 4) >> 3, a),
        clip((c + b + a + other + 2) >> 2, b),
        clip((2 * d + 3 * c + b + a + other + 4) >> 3, c),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_strength_compares_picture_identity_and_both_list_pairings() {
        let v = |slot, x| {
            Some(Vector {
                mv: [x, 0],
                index: 0,
                slot,
            })
        };
        assert!(!motion_edge([v(0, 0), None], [None, v(0, 3)]));
        assert!(motion_edge([v(0, 0), None], [None, v(0, 4)]));
        assert!(motion_edge([v(0, 0), None], [v(1, 0), None]));
        assert!(!motion_edge([v(0, 8), v(1, 1)], [v(1, 2), v(0, 7)]));
        assert!(!motion_edge([v(0, 8), v(0, 1)], [v(0, 2), v(0, 7)]));
        assert!(motion_edge([v(0, 8), v(0, 1)], [v(0, 2), v(0, 12)]));
        assert!(motion_edge([v(0, 8), None], [v(0, 8), v(0, 8)]));
    }
}
