//! Motion compensation (section 8.5.2). Positions use sixteenths of a plane sample.

use media_picture::{Picture, Plane as Source, Sample};

use crate::block::{Cell, Plane};
use crate::motion::Vector;
use crate::tables::SUBPEL;
use crate::{Error, Frame, FrameKind};

/// Starting position and increment in a reference plane along one axis.
#[derive(Clone, Copy)]
struct Axis {
    /// Position of the first sample, possibly beyond either edge.
    start: i32,

    /// Distance to the next sample, from 1 to 32.
    step: i32,
}

impl Axis {
    /// Clamp relative to the full prediction block before scaling. Only the fractional
    /// part of the scaled position uses the luma coordinate on a chroma plane.
    fn new(
        origin: usize,
        size: usize,
        extent: usize,
        offset: usize,
        spacing: usize,
        motion: i16,
        scale: i64,
    ) -> Self {
        let origin = i64::try_from(origin).expect("block coordinate");
        let end = i64::try_from(extent).expect("plane dimension");
        let size = i64::try_from(size).expect("block side");
        let spacing = i64::try_from(spacing).expect("plane spacing");
        let pos = origin + i64::try_from(offset).expect("sub-block coordinate");
        let mv = (2 * i64::from(motion) / spacing)
            .clamp(-16 * (origin + size + 4), 16 * (end - origin + 3));
        let base = (pos * scale) >> 14;
        let fraction = ((16 * pos * spacing * scale) >> 14) & 15;
        let start = 16 * base + ((mv * scale) >> 14) + fraction;
        Self {
            start: i32::try_from(start).expect("scaled sample coordinate"),
            step: i32::try_from((16 * scale) >> 14).expect("scale at most two"),
        }
    }
}

/// Motion for a 4 by 4 chroma region, rounding half units away from zero.
fn average(v: [Vector; 4], part: usize, sx: usize, sy: usize) -> Vector {
    let component = |values: [i16; 4]| {
        let values = values.map(i32::from);
        let (sum, count) = match (sx, sy) {
            (2, 2) => (values.iter().sum::<i32>(), 4),
            // Section 8.5.2.1 uses luma positions 1 and 2 for the bottom 4:2:2 block.
            (2, 1) => (values[part] + values[part + 1], 2),
            (1, 2) => (values[part] + values[part + 2], 2),
            _ => (values[part], 1),
        };
        i16::try_from((sum + sum.signum() * (count / 2)) / count).expect("mean of vectors")
    };
    Vector {
        x: component(v.map(|m| m.x)),
        y: component(v.map(|m| m.y)),
    }
}

/// The filter coefficients for all fractional positions.
type Kernel = [[i32; 8]; 16];

impl<S: Sample> Plane<'_, S> {
    pub(super) fn inter(
        &mut self,
        frame: &Frame<'_>,
        slots: &[Option<Picture>; 8],
        position: [usize; 2],
        index: usize,
        cell: Cell,
    ) -> Result<(), Error> {
        let FrameKind::Inter(inter) = frame.kind else {
            unreachable!("inter block")
        };
        let format = frame.image.format;
        let (sx, sy) = format.layout.step(index);
        let (sx, sy) = (sx as usize, sy as usize);
        let [x, y] = [position[0] * 8 / sx, position[1] * 8 / sy];
        let (width, height) = cell.dimensions(sx, sy);
        let small = cell.size.contains(&4);
        let (w, h) = if small { (4, 4) } else { (width, height) };
        let kernel = &SUBPEL[cell.filter.expect("interpolation filter") as usize];
        for (list, &id) in cell.refs.iter().enumerate() {
            if id == 0 {
                break;
            }
            let reference = inter.references[usize::from(id - 1)];
            if !frame.image.can_use(reference.image) {
                return Err(Error::Value("reference size"));
            }
            let source = slots[usize::from(reference.slot)]
                .as_ref()
                .ok_or(Error::NoReference)?;
            let size = reference.image.format;
            let scale_x = (i64::from(size.width) << 14) / i64::from(format.width);
            let scale_y = (i64::from(size.height) << 14) / i64::from(format.height);
            for dy in (0..height).step_by(h) {
                for dx in (0..width).step_by(w) {
                    let vectors = cell.vectors[list];
                    let mv = if small {
                        average(vectors, dy / h * (width / w) + dx / w, sx, sy)
                    } else {
                        vectors[0]
                    };
                    let block = Prediction {
                        x: Axis::new(x, width, self.width, dx, sx, mv.x, scale_x),
                        y: Axis::new(y, height, self.height, dy, sy, mv.y, scale_y),
                        width: w,
                        height: h,
                        first: (y + dy) * self.stride + x + dx,
                        blend: list != 0,
                        kernel,
                    };
                    match source {
                        Picture::Eight(samples) => block.apply(self, samples.plane(index)),
                        Picture::Sixteen(samples) => block.apply(self, samples.plane(index)),
                    }
                }
            }
        }
        Ok(())
    }
}

/// Placement and sampling of one prediction from a single reference.
struct Prediction {
    /// Horizontal positions in the reference.
    x: Axis,

    /// Vertical positions in the reference.
    y: Axis,

    /// Output columns.
    width: usize,

    /// Output rows.
    height: usize,

    /// Index of the first sample in the destination plane.
    first: usize,

    /// Average with the prediction already there.
    blend: bool,

    /// Coefficients indexed by fractional position.
    kernel: &'static Kernel,
}

impl Prediction {
    /// Keep the eight horizontally filtered rows needed by the vertical filter. Even
    /// at the largest scale the next row needs at most two new rows of source data.
    fn apply<S: Sample, R: Sample>(&self, output: &mut Plane<'_, S>, source: Source<'_, R>) {
        let max = (1 << output.depth) - 1;
        let mut rows = [[0_u16; 64]; 8];
        let mut next = (self.y.start >> 4) - 3;
        let mut position = self.y.start;
        for row in 0..self.height {
            let start = self.first + row * output.stride;
            let out = &mut output.samples[start..][..self.width];
            let base = position >> 4;
            let phase = usize::from(position.to_le_bytes()[0] & 15);
            position += self.y.step;
            if phase == 0 {
                let samples = source.row(edge(base, source.height()));
                self.horizontal(samples, &mut rows[0][..self.width], max);
                for (to, value) in out.iter_mut().zip(rows[0]) {
                    self.put(to, value);
                }

                // A scaled prediction may switch from a copy back to filtering.
                next = (position >> 4) - 3;
                continue;
            }
            while next <= base + 4 {
                let samples = source.row(edge(next, source.height()));
                self.horizontal(
                    samples,
                    &mut rows[usize::from(next.to_le_bytes()[0] & 7)][..self.width],
                    max,
                );
                next += 1;
            }
            let taps = &self.kernel[phase];
            let first = usize::from((base - 3).to_le_bytes()[0] & 7);
            for (x, to) in out.iter_mut().enumerate() {
                let mut sum = 0;
                for (i, &tap) in taps.iter().enumerate() {
                    sum += tap * i32::from(rows[(first + i) & 7][x]);
                }
                self.put(to, clip(sum, max));
            }
        }
    }

    fn horizontal<R: Sample>(&self, samples: &[R], out: &mut [u16], max: i32) {
        let mut position = self.x.start;
        for to in out {
            let base = position >> 4;
            let phase = usize::from(position.to_le_bytes()[0] & 15);
            position += self.x.step;
            if phase == 0 {
                *to = samples[edge(base, samples.len())].into();
                continue;
            }
            let mut sum = 0;
            for (delta, &tap) in (-3..=4).zip(&self.kernel[phase]) {
                sum += tap * i32::from(samples[edge(base + delta, samples.len())].into());
            }
            *to = clip(sum, max);
        }
    }

    fn put<S: Sample>(&self, to: &mut S, value: u16) {
        let value = if self.blend {
            (value + (*to).into()).div_ceil(2)
        } else {
            value
        };
        *to = S::try_from(value).expect("sample depth");
    }
}

fn edge(index: i32, len: usize) -> usize {
    usize::try_from(index).unwrap_or(0).min(len - 1)
}

fn clip(sum: i32, max: i32) -> u16 {
    u16::try_from(((sum + 64) >> 7).clamp(0, max)).expect("clipped sample")
}

#[cfg(test)]
mod tests {
    use super::{Axis, Vector, average};

    #[test]
    fn chroma_motion_rounds_signed_ties_away_from_zero() {
        let vectors = [6, 3, 2, -1].map(|x| Vector { x, y: -x });

        // The second 4:2:2 chroma block uses the two middle vectors.
        assert_eq!(average(vectors, 1, 2, 1), Vector { x: 3, y: -3 });
        assert_eq!(average(vectors, 1, 1, 2), Vector { x: 1, y: -1 });
        assert_eq!(average(vectors, 0, 2, 2), Vector { x: 3, y: -3 });
        assert_eq!(average(vectors, 3, 1, 1), vectors[3]);
    }

    #[test]
    fn scaled_chroma_uses_the_fraction_of_the_luma_position() {
        // At 7/8 scale the integer part is floor(6 * 7/8) and the fraction
        // is taken at luma position 12, before adding the scaled motion.
        let axis = Axis::new(6, 8, 24, 0, 2, -7, 14 << 10);
        assert_eq!((axis.start, axis.step), (81, 14));
    }

    #[test]
    fn motion_is_clamped_before_scaling_at_both_scale_limits() {
        let left = Axis::new(0, 8, 24, 0, 1, -16383, 2 << 14);
        assert_eq!((left.start, left.step), (-384, 32));
        let right = Axis::new(16, 8, 24, 0, 1, 16382, 1 << 10);
        assert_eq!((right.start, right.step), (27, 1));
    }
}
