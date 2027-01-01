//! Film grain for a displayed picture (section 7.18.3). Reference samples never change.

use alloc::sync::Arc;
use core::ops::{BitAnd, Shl, Shr};

use media_picture::{Format, Frame as Canvas, Picture};

use super::Pixel;
use super::tables::GAUSSIAN;
use crate::{ColorGrain, Grain, GrainPoint};

/// Signed rounding toward the larger integer on ties, including an unshifted 12-bit sample.
fn round(value: i32, shift: u32) -> i32 {
    if shift == 0 {
        value
    } else {
        (value + 1_i32.shl(shift - 1)).shr(shift)
    }
}

/// Shift register of the grain generator (`RandomRegister`).
struct Random(u16);

impl Random {
    fn next(&mut self, bits: u32) -> usize {
        let r = self.0;
        let low = (r ^ r.shr(1_u32) ^ r.shr(3_u32) ^ r.shr(12_u32)).bitand(1);
        self.0 = r.shr(1_u32) | low.shl(15_u32);
        usize::from(self.0.shr(16 - bits))
    }

    /// The start of a stripe of 32 luma rows. All planes use the same offsets.
    fn stripe(seed: u16, row: usize) -> Self {
        let high = (row * 37 + 178).to_le_bytes()[0];
        let low = (row * 173 + 105).to_le_bytes()[0];
        Self(seed ^ u16::from_be_bytes([high, low]))
    }

    /// The upper left sample of a patch of noise in this plane.
    fn offset(&mut self, pattern: &Pattern) -> (usize, usize) {
        let bits = self.next(8);
        let start = |n, step| 3 + (6 + 2 * n) / step;
        (start(bits / 16, pattern.dx), start(bits % 16, pattern.dy))
    }
}

/// Filtered noise for one plane. Subsampled planes use only the upper left part.
struct Pattern {
    /// Grain in sample units. Extra columns and rows supply the overlap at block boundaries.
    samples: [[i16; 82]; 73],

    /// Number of horizontal luma samples per sample of this plane.
    dx: usize,

    /// Number of vertical luma samples per sample of this plane.
    dy: usize,

    /// The negative extent of the signed grain range.
    center: i32,
}

impl Pattern {
    /// Generates white noise and then filters it in place, in raster order (`LumaGrain`, `CbGrain`, `CrGrain`).
    fn new(grain: &Grain, format: &Format, plane: usize, luma: Option<&Self>) -> Self {
        let bits = u32::from(format.luma_bits);
        let (dx, dy) = format.layout.step(plane);
        let mut pattern = Self {
            samples: [[0; 82]; 73],
            dx: dx as usize,
            dy: dy as usize,
            center: 1_i32.shl(bits - 1),
        };
        let (salt, weights) = match plane {
            0 if grain.luma.is_empty() => return pattern,
            0 => (0, &grain.luma_weights),
            1 => (0xb524, &grain.cb.weights),
            _ => (0x49d8, &grain.cr.weights),
        };
        let mut random = Random(grain.seed ^ salt);
        let width = if dx == 1 { 82 } else { 44 };
        let height = if dy == 1 { 73 } else { 38 };
        let shift = 12 - bits + u32::from(grain.random_shift);
        for row in &mut pattern.samples[..height] {
            for sample in &mut row[..width] {
                let value = i32::from(GAUSSIAN[random.next(11)]);
                *sample = i16::try_from(round(value, shift)).expect("white noise fits in 12 bits");
            }
        }
        let reach = usize::from(grain.reach);
        for y in 3..height {
            for x in 3..width - 3 {
                let mut sum = 0;
                let mut taps = weights.iter();
                for (i, row) in pattern.samples[y - reach..=y].iter().enumerate() {
                    let end = if i == reach { x } else { x + reach + 1 };
                    for (&sample, &weight) in row[x - reach..end].iter().zip(&mut taps) {
                        sum += i32::from(sample) * i32::from(weight);
                    }
                }
                if let (Some(brightness), Some(&last)) = (luma, taps.next()) {
                    sum += brightness.average(x, y, pattern.dx, pattern.dy) * i32::from(last);
                }
                let sample =
                    i32::from(pattern.samples[y][x]) + round(sum, u32::from(grain.weight_shift));
                pattern.samples[y][x] = i16::try_from(pattern.clip(sample)).expect("clipped grain");
            }
        }
        pattern
    }

    /// Noise at the luma positions covered by one chroma sample. The three-sample border is not subsampled.
    fn average(&self, x: usize, y: usize, dx: usize, dy: usize) -> i32 {
        let left = 3 + (x - 3) * dx;
        let top = 3 + (y - 3) * dy;
        let mut total = 0;
        for row in &self.samples[top..top + dy] {
            for &v in &row[left..left + dx] {
                total += i32::from(v);
            }
        }
        round(total, (dx * dy).ilog2())
    }

    fn clip(&self, value: i32) -> i32 {
        value.clamp(-self.center, self.center - 1)
    }

    /// Overlap of the first two samples, or a single sample along a subsampled axis.
    fn blend(&self, old: i32, new: i32, step: usize, index: usize) -> i32 {
        let (a, b) = match (step, index) {
            (2, _) => (23, 22),
            (_, 0) => (27, 17),
            _ => (17, 27),
        };
        self.clip(round(a * old + b * new, 5))
    }
}

/// One random patch and the patch to its left, if their edges overlap.
#[derive(Clone, Copy)]
struct Patch {
    /// Coordinates in the noise pattern.
    here: (usize, usize),

    /// Coordinates of the preceding patch in this stripe.
    left: Option<(usize, usize)>,
}

impl Patch {
    /// Blend horizontally before the vertical overlap, including at corners.
    fn sample(self, pattern: &Pattern, x: usize, y: usize) -> i32 {
        let get = |(left, top): (usize, usize), offset| {
            i32::from(pattern.samples[top + y][left + x + offset])
        };
        let value = get(self.here, 0);
        if x < 2 / pattern.dx
            && let Some(left) = self.left
        {
            return pattern.blend(get(left, 32 / pattern.dx), value, pattern.dx, x);
        }
        value
    }
}

/// Strength at each 8-bit level (`ScalingLut`). Higher depths interpolate between successive levels.
struct Strength([i32; 256]);

impl Strength {
    fn new(points: &[GrainPoint]) -> Self {
        let Some(first) = points.first() else {
            return Self([0; 256]);
        };
        let mut levels = [i32::from(first.strength); 256];
        let mut previous = first;
        for next in &points[1..] {
            let distance = i32::from(next.value - previous.value);
            let change = i32::from(next.strength) - i32::from(previous.strength);
            let delta = change * ((65536 + distance / 2) / distance);
            let ramp = &mut levels[usize::from(previous.value)..usize::from(next.value)];
            for (x, level) in (0..).zip(ramp) {
                *level = i32::from(previous.strength) + round(x * delta, 16);
            }
            previous = next;
        }
        levels[usize::from(previous.value)..].fill(i32::from(previous.strength));
        Self(levels)
    }

    fn at(&self, value: i32, shift: u32) -> i32 {
        let level = value.shr(shift).cast_unsigned() as usize;
        let start = self.0[level];
        if shift == 0 || level == 255 {
            return start;
        }
        let rem = value.bitand(1_i32.shl(shift) - 1);
        start + round((self.0[level + 1] - start) * rem, shift)
    }
}

impl ColorGrain {
    /// Luma and chroma contributions to the index of the strength table.
    fn index(&self, luma: i32, color: i32, shift: u32) -> i32 {
        let mixed =
            luma * (i32::from(self.luma_share) - 128) + color * (i32::from(self.color_share) - 128);
        let offset = (i32::from(self.offset) - 256).shl(shift);
        (mixed.shr(6_u32) + offset).clamp(0, 256_i32.shl(shift) - 1)
    }
}

impl Grain {
    /// Renders only into a fresh display canvas. All planes read the original, ungrained brightness.
    pub(crate) fn render(&self, source: &Picture, output: &mut Picture) {
        match (source, output) {
            (Picture::Eight(from), Picture::Eight(to)) => {
                self.apply(from, Arc::get_mut(to).expect("fresh display picture"));
            }
            (Picture::Sixteen(from), Picture::Sixteen(to)) => {
                self.apply(from, Arc::get_mut(to).expect("fresh display picture"));
            }
            _ => unreachable!("display and reference use the same depth"),
        }
    }

    fn apply<S: Pixel>(&self, source: &Canvas<S>, output: &mut Canvas<S>) {
        let format = source.format();
        let brightness = Pattern::new(self, format, 0, None);
        for plane in 0..format.layout.planes() {
            let color = match plane {
                1 => Some(&self.cb),
                2 => Some(&self.cr),
                _ => None,
            };
            let points = match color {
                Some(c) if !self.is_from_luma => &c.points,
                _ => &self.luma,
            };
            if points.is_empty() && (plane == 0 || !self.is_from_luma) {
                for (to, from) in output
                    .stored_mut(plane)
                    .rows_mut()
                    .zip(source.plane(plane).rows())
                {
                    to.copy_from_slice(from);
                }
                continue;
            }
            let chroma;
            let pattern = if plane == 0 {
                &brightness
            } else {
                chroma = Pattern::new(self, format, plane, Some(&brightness));
                &chroma
            };
            self.add(
                source,
                output,
                plane,
                pattern,
                &Strength::new(points),
                color,
            );
        }
    }

    /// Advance the random generators of adjacent stripes together. Recreating the offsets of the upper
    /// stripe avoids allocating a noise image or even a row as wide as the picture.
    fn add<S: Pixel>(
        &self,
        source: &Canvas<S>,
        output: &mut Canvas<S>,
        plane: usize,
        pattern: &Pattern,
        strength: &Strength,
        color: Option<&ColorGrain>,
    ) {
        let input = source.plane(plane);
        let luma = source.plane(0);
        let dst = output.stored_mut(plane).into_samples();
        let shift = u32::from(source.format().luma_bits - 8);
        let (min, max) = if self.is_limited {
            let top = if plane == 0 || source.format().color.matrix == 0 {
                235_i32
            } else {
                240
            };
            (16_i32.shl(shift), top.shl(shift))
        } else {
            (0, 256_i32.shl(shift) - 1)
        };
        let (dx, dy) = (pattern.dx, pattern.dy);
        let (width, height) = (32 / dx, 32 / dy);
        for (stripe, top) in (0..input.height()).step_by(height).enumerate() {
            let mut current = Random::stripe(self.seed, stripe);
            let mut above =
                (self.has_overlap && stripe != 0).then(|| Random::stripe(self.seed, stripe - 1));
            let (mut left, mut corner) = (None, None);
            for start in (0..input.width()).step_by(width) {
                let patch = Patch {
                    here: current.offset(pattern),
                    left,
                };
                let upper = above.as_mut().map(|r| Patch {
                    here: r.offset(pattern),
                    left: corner,
                });
                if self.has_overlap {
                    left = Some(patch.here);
                    corner = upper.map(|p| p.here);
                }
                let across = width.min(input.width() - start);
                for y in 0..height.min(input.height() - top) {
                    let row = input.row(top + y);
                    let light = luma.row((top + y) * dy);
                    let base = (top + y) * input.width() + start;
                    for (x, to) in dst[base..base + across].iter_mut().enumerate() {
                        let mut noise = patch.sample(pattern, x, y);
                        if y < 2 / dy
                            && let Some(other) = upper
                        {
                            noise =
                                pattern.blend(other.sample(pattern, x, height + y), noise, dy, y);
                        }
                        let value = row[start + x].value();
                        let index = if let Some(c) = color {
                            let at = (start + x) * dx;
                            let mut average = light[at].value();
                            if dx == 2 {
                                average = round(
                                    average + light[(at + 1).min(light.len() - 1)].value(),
                                    1,
                                );
                            }
                            if self.is_from_luma {
                                average
                            } else {
                                c.index(average, value, shift)
                            }
                        } else {
                            value
                        };
                        let change = round(
                            noise * strength.at(index, shift),
                            u32::from(self.strength_shift),
                        );
                        *to = S::of((value + change).clamp(min, max));
                    }
                }
            }
        }
    }
}
