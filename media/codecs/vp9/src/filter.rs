//! In-loop deblocking, section 8.8. Every edge sees the output of earlier edges.

use media_picture::{Frame as Samples, Sample};

use crate::Frame;
use crate::block::{Cell, Grid};

/// Process superblocks in raster order, crossing tile boundaries. Planes are independent.
pub(super) fn apply<S: Sample>(frame: &Frame<'_>, grid: &Grid, output: &mut Samples<S>) {
    if frame.filter.level == 0 {
        return;
    }
    let format = frame.image.format;
    for plane in 0..3 {
        let (sx, sy) = format.layout.step(plane);
        let stored = output.stored_mut(plane);
        let mut pass = Pass {
            stride: stored.stride(),
            samples: stored.into_samples(),
            grid,
            frame,
            sx: sx as usize,
            sy: sy as usize,
        };
        for y in (0..8 * grid.rows / pass.sy).step_by(64 / pass.sy) {
            for x in (0..8 * grid.cols / pass.sx).step_by(64 / pass.sx) {
                pass.edges(x, y, false);
                pass.edges(x, y, true);
            }
        }
    }
}

/// One plane with coordinates in samples except for the shared luma grid.
struct Pass<'a, S> {
    /// Plane samples including the unused edges of the last superblocks.
    samples: &'a mut [S],

    /// Stored row length.
    stride: usize,

    /// The luma block covering each cell.
    grid: &'a Grid,

    /// Filter and segmentation settings.
    frame: &'a Frame<'a>,

    /// Luma columns per sample.
    sx: usize,

    /// Luma rows per sample.
    sy: usize,
}

impl<S: Sample> Pass<'_, S> {
    fn edges(&mut self, x: usize, y: usize, horizontal: bool) {
        let width = self.grid.cols * 8 / self.sx;
        let height = self.grid.rows * 8 / self.sy;
        let (step, along, across, down) = if horizontal {
            (self.stride, 1, self.sy, self.sx)
        } else {
            (1, self.stride, self.sx, self.sy)
        };
        for edge in 0..16 / across {
            for offset in (0..64 / down).step_by(8) {
                let (col, row) = if horizontal {
                    (x + offset, y + 4 * edge)
                } else {
                    (x + 4 * edge, y + offset)
                };
                let (pos, end) = if horizontal {
                    (row, height)
                } else {
                    (col, width)
                };
                if col >= width || row >= height || pos == 0 {
                    continue;
                }

                // All eight samples use the same settings, rounded down to a chroma cell.
                let cell = self.grid.at(col / 8 * self.sx, row / 8 * self.sy);
                let (w, h) = cell.dimensions(self.sx, self.sy);
                let tx = cell.transform(w, h);
                let block = usize::from(cell.size[usize::from(horizontal)]).max(8 * across);
                let boundary = (pos * across).is_multiple_of(block);
                let crosses_right = horizontal && self.sx == 2 && col + 8 > width && edge & 1 != 0;
                if !boundary
                    && (crosses_right
                        || !edge.is_multiple_of(1 << tx)
                        || (cell.refs[0] != 0 && cell.skip))
                {
                    continue;
                }
                let level = level(self.frame, cell);
                if level == 0 {
                    continue;
                }
                let strength = Strength::new(
                    level,
                    self.frame.filter.sharpness,
                    self.frame.image.format.luma_bits,
                );
                let mut size = (4 << tx).min(16);
                if edge.is_multiple_of(8) {
                    size = size.max(8);
                }
                if pos + 8 > end {
                    size = size.min(8);
                }
                let len = if horizontal {
                    width - col
                } else {
                    height - row
                };
                for i in 0..len.min(8) {
                    strength.filter(
                        self.samples,
                        row * self.stride + col + i * along,
                        step,
                        size,
                    );
                }
            }
        }
    }
}

fn level(frame: &Frame<'_>, cell: Cell) -> i32 {
    let filter = frame.filter;
    let map = &frame.segmentation;
    let mut strength = i32::from(filter.level);
    if map.is_enabled
        && let Some(value) = map.segments[usize::from(cell.segment)].filter
    {
        if map.is_absolute {
            strength = 0;
        }
        strength = (strength + i32::from(value)).clamp(0, 63);
    }
    if filter.uses_deltas {
        let reference = usize::from(cell.refs[0]);
        strength += i32::from(filter.reference[reference]) << (filter.level >> 5);
        if reference != 0 {
            let mode = usize::from(cell.luma[3] != 12);
            strength += i32::from(filter.mode[mode]) << (filter.level >> 5);
        }
    }
    strength.clamp(0, 63)
}

/// Thresholds in units of the actual samples, including high bit depths.
struct Strength {
    /// Largest adjacent difference within either side.
    limit: i32,

    /// Weighted difference across the edge.
    boundary: i32,

    /// Beyond this, use just one output on each side for the narrow filter.
    variance: i32,

    /// Tolerance for a flat region.
    flat: i32,

    /// Width of the signed range used for intermediate calculations, divided by two.
    mid: i32,
}

impl Strength {
    fn new(level: i32, sharpness: u8, depth: u8) -> Self {
        let shift = u8::from(sharpness > 0) + u8::from(sharpness > 4);
        let mut limit = (level >> shift).max(1);
        if sharpness > 0 {
            limit = limit.min(9 - i32::from(sharpness));
        }
        let scale = 1 << (depth - 8);
        Self {
            limit: limit * scale,
            boundary: (2 * (level + 2) + limit) * scale,
            variance: (level >> 4) * scale,
            flat: scale,
            mid: 128 * scale,
        }
    }

    /// The boundary is between positions 7 and 8. Keep all inputs intact until each
    /// output has been computed from the unfiltered neighborhood.
    fn filter<S: Sample>(&self, data: &mut [S], pos: usize, step: usize, size: usize) {
        let mut values = [0_i32; 16];
        let first = pos - 4 * step;
        for (i, v) in values[4..12].iter_mut().enumerate() {
            *v = i32::from(data[first + i * step].into());
        }
        let diff = |i: usize, j: usize| (values[i] - values[j]).abs();
        if diff(7, 8) * 2 + diff(6, 9) / 2 > self.boundary
            || (4..7).any(|i| diff(i, i + 1) > self.limit || diff(i + 4, i + 5) > self.limit)
        {
            return;
        }
        let write = |value: i32| {
            S::try_from(u16::try_from(value).expect("sample in range")).expect("sample depth")
        };
        let flat =
            size > 4 && (4..7).all(|i| diff(i, 7) <= self.flat && diff(15 - i, 8) <= self.flat);
        if !flat {
            let high = diff(6, 7) > self.variance || diff(8, 9) > self.variance;
            let signed = |v: i32| v.clamp(-self.mid, self.mid - 1);
            let sample = |v: i32| write(v.clamp(0, 2 * self.mid - 1));
            let outer = if high {
                signed(values[6] - values[9])
            } else {
                0
            };
            let filter = signed(outer + 3 * (values[8] - values[7]));
            let right = signed(filter + 4) >> 3;
            let left = signed(filter + 3) >> 3;
            data[pos] = sample(values[8] - right);
            data[pos - step] = sample(values[7] + left);
            if !high {
                let half = (right + 1) >> 1;
                data[pos + step] = sample(values[9] - half);
                data[pos - 2 * step] = sample(values[6] + half);
            }
            return;
        }
        let mut radius = 3;
        if size == 16 {
            for i in 0..4 {
                values[i] = i32::from(data[pos - (8 - i) * step].into());
                values[15 - i] = i32::from(data[pos + (7 - i) * step].into());
            }
            if (0..4).all(|i| {
                (values[i] - values[7]).abs() <= self.flat
                    && (values[15 - i] - values[8]).abs() <= self.flat
            }) {
                radius = 7;
            }
        }

        // The wide filter is a sliding sum with repeated endpoints and double center weight.
        let low = 7 - radius;
        let high = 8 + radius;
        let mut sum = values[low] * i32::try_from(radius).expect("filter radius")
            + values[low + 1..=8].iter().sum::<i32>();
        let shift = if radius == 7 { 4 } else { 3 };
        for i in low + 1..high {
            let value = (sum + values[i] + (1 << (shift - 1))) >> shift;
            data[first + i * step - 4 * step] = write(value);
            sum += values[(i + radius + 1).min(high)] - values[i.saturating_sub(radius).max(low)];
        }
    }
}
