//! Intra prediction (section 8.5.1). A transform uses only samples already reconstructed.

use media_picture::Sample;

use crate::block::Plane;

/// Index of the top left sample. The left edge runs backwards from it, the top edge forwards.
const CORNER: usize = 32;

impl<S: Sample> Plane<'_, S> {
    /// Predict a square whose top left is inside the 8-sample grid. At most four extra
    /// samples are available on the right, and only for a 4 by 4 transform inside a block.
    pub(super) fn predict(&mut self, x: usize, y: usize, size: usize, mode: u8, right: bool) {
        let mid = 1 << (self.depth - 1);
        let above = y != 0;
        let left = x != self.start;
        let mut edge = [mid - 1; 97];
        if above {
            let count = if size == 4 && right { 8 } else { size };
            let row = &self.samples[(y - 1) * self.stride..];
            for (i, value) in edge[CORNER + 1..][..count].iter_mut().enumerate() {
                *value = i32::from(row[(x + i).min(self.width - 1)].into());
            }
            let last = edge[CORNER + count];
            edge[CORNER + count + 1..].fill(last);
            edge[CORNER] = if left {
                i32::from(row[x - 1].into())
            } else {
                mid + 1
            };
        }
        if left {
            for i in 0..size {
                let pos = (y + i).min(self.height - 1) * self.stride + x - 1;
                edge[CORNER - i - 1] = i32::from(self.samples[pos].into());
            }
        } else {
            edge[..CORNER].fill(mid + 1);
        }
        let dc = if mode == 0 && (above || left) {
            let top = &edge[CORNER + 1..][..if above { size } else { 0 }];
            let vertical = &edge[CORNER - if left { size } else { 0 }..CORNER];
            let sum: i32 = top.iter().chain(vertical).sum();
            let shift = size.ilog2() + u32::from(above && left);
            (sum + (1 << (shift - 1))) >> shift
        } else {
            mid
        };
        let three = |i| (edge[i - 1] + 2 * edge[i] + edge[i + 1] + 2) >> 2;
        for dy in 0..size {
            let first = (y + dy) * self.stride + x;
            for (dx, to) in self.samples[first..][..size].iter_mut().enumerate() {
                let a = CORNER + 1 + dx;
                let l = CORNER - 1 - dy;
                let prediction = match mode {
                    0 => dc,
                    1 => edge[a],
                    2 => edge[l],
                    3 if dx + dy + 2 == 2 * size => edge[CORNER + 2 * size],
                    3 => three(a + dy + 1),
                    4 => three(CORNER + dx - dy),
                    5 => slanted(&edge, dx, dy, false),
                    6 => slanted(&edge, dy, dx, true),
                    7 if dy + dx / 2 >= size - 1 => edge[CORNER - size],
                    7 if dx & 1 == 0 => average(edge[l - dx / 2], edge[l - dx / 2 - 1]),
                    7 if dy + dx / 2 == size - 2 => {
                        (edge[CORNER - size + 1] + 3 * edge[CORNER - size] + 2) >> 2
                    }
                    7 => three(l - dx / 2 - 1),
                    8 if dy & 1 == 0 => average(edge[a + dy / 2], edge[a + dy / 2 + 1]),
                    8 => three(a + dy / 2 + 1),
                    9 => (edge[a] + edge[l] - edge[CORNER]).clamp(0, 2 * mid - 1),
                    _ => unreachable!("intra mode tree has ten leaves"),
                };
                *to = S::try_from(u16::try_from(prediction).expect("sample in range"))
                    .expect("sample depth");
            }
        }
    }
}

fn average(a: i32, b: i32) -> i32 {
    (a + b + 1) >> 1
}

/// D117 and its transpose D153. Along a diagonal two rows and one column lead back
/// to the same reference samples. Beyond the corner the step is a whole sample.
fn slanted(edge: &[i32; 97], x: usize, y: usize, transpose: bool) -> i32 {
    let at = |i: usize| edge[if transpose { 2 * CORNER - i } else { i }];
    if 2 * x >= y && y & 1 == 0 {
        let first = CORNER + x - y / 2;
        return average(at(first), at(first + 1));
    }
    let center = if 2 * x >= y {
        CORNER + x - y / 2
    } else {
        CORNER + 2 * x + 1 - y
    };
    (at(center - 1) + 2 * at(center) + at(center + 1) + 2) >> 2
}
