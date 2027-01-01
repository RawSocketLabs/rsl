//! Reduce the displayed YUV planes before rounding to the encoder's precision.

use media_picture::{Edges, Format, Frame, Picture, Range, Sample, Siting};

use super::{Target, decode};
use crate::Refusal;

/// Divide by the first number after multiplying by the second.
/// Limited range keeps the same code values at the reference levels.
pub(super) const fn precision(bits: u8, range: Range) -> (u32, u32) {
    match range {
        Range::Full => ((1_u32 << bits) - 1, 255),
        _ => (1_u32 << (bits - 8), 1),
    }
}

/// Use the actual output width to calculate the height. Round once,
/// with exact halves going to the taller size unless it would enlarge.
fn dimensions(format: Format, target: Target, most: u32) -> Result<(u32, u32), Refusal> {
    let unit = match target {
        Target::H264 => 2,
        Target::Av1 => 1,
    };
    let width = most / unit * unit;
    if width == 0 {
        return Err(Refusal::VideoWidth);
    }
    if format.height < unit {
        return Err(target.unsupported());
    }
    let pixels = u64::from(width) * u64::from(format.height);
    let divisor = u64::from(format.width) * u64::from(unit);
    let rows = (pixels + divisor / 2) / divisor;
    let height = u32::try_from(rows.clamp(1, u64::from(format.height / unit)))
        .expect("bounded by the input height")
        * unit;
    Ok((width, height))
}

/// One output interval covers `weight` units, one input sample `step`.
/// The two grids use the luma dimensions even on a partial chroma cell.
#[derive(Clone, Copy)]
struct Axis {
    /// Length of a source cell.
    step: i64,

    /// Length of a destination cell mapped back to the source.
    weight: i64,

    /// Start of the first mapped cell relative to the first source edge.
    start: i64,
}

impl Axis {
    /// The displacement of a chroma sample from the middle of its
    /// two-pixel cell is zero or a quarter of that cell. Apply it at
    /// both ends of the transformation, before and after scaling.
    fn new(input: u32, output: u32, quarter: i64) -> Self {
        Self {
            step: 4 * i64::from(output),
            weight: 4 * i64::from(input),
            start: quarter * i64::from(input - output),
        }
    }

    /// Consecutive source samples and their overlaps with one output
    /// cell. Extend the two outer samples beyond the image boundaries.
    fn weights(self, index: usize, count: usize) -> impl Iterator<Item = (usize, u64)> {
        // The decoder limits each picture to 2^30 bytes, so even the
        // product of two lengths on the same axis fits a signed 64-bit word.
        let mut left = self.start + i64::try_from(index).expect("output plane index") * self.weight;
        let right = left + self.weight;
        let mut i = usize::try_from(left / self.step)
            .unwrap_or(0)
            .min(count - 1);
        std::iter::from_fn(move || {
            if left == right {
                return None;
            }
            let end = if i + 1 == count {
                right
            } else {
                right.min(i64::try_from(i + 1).expect("input plane edge") * self.step)
            };
            let part = (i, (end - left).cast_unsigned());
            left = end;
            i += 1;
            Some(part)
        })
    }
}

/// Position within a 2×2 luma cell, in quarters relative to its center.
const fn displacement(siting: Siting) -> (i64, i64) {
    match siting {
        Siting::Unspecified | Siting::Left => (-1, 0),
        Siting::Center => (0, 0),
        Siting::TopLeft => (-1, -1),
        Siting::Top => (0, -1),
        Siting::BottomLeft => (-1, 1),
        Siting::Bottom => (0, 1),
    }
}

fn filter<S: Sample>(source: &Frame<S>, output: &mut Frame<u8>) {
    let input = source.format();
    let to = *output.format();
    for p in 0..3 {
        let plane = source.plane(p);
        let (dx, dy) = if p == 0 {
            (0, 0)
        } else {
            displacement(to.siting)
        };
        let across = Axis::new(input.width, to.width, dx);
        let down = Axis::new(input.height, to.height, dy);
        let (divisor, factor) = precision(input.bits(p), to.color.range);

        // Each area weighs 16 × the luma sample count (at most 2^30).
        // Even a 16-bit sample times that area and 255 fits in u64.
        let area = (across.weight * down.weight).cast_unsigned() * u64::from(divisor);
        for (y, row) in output.stored_mut(p).rows_mut().enumerate() {
            // Accumulate a strip in source row order without allocating an
            // intermediate picture or rounding the horizontal pass.
            const STRIP: usize = 256;
            for (block, pixels) in row.chunks_mut(STRIP).enumerate() {
                let mut sums = [0_u64; STRIP];
                for (j, vertical) in down.weights(y, plane.height()) {
                    let line = plane.row(j);
                    for (x, sum) in sums[..pixels.len()].iter_mut().enumerate() {
                        let horizontal: u64 = across
                            .weights(block * STRIP + x, line.len())
                            .map(|(i, weight)| u64::from(line[i].into()) * weight)
                            .sum();
                        *sum += horizontal * vertical;
                    }
                }
                for (pixel, sum) in pixels.iter_mut().zip(&sums) {
                    let rounded = (sum * u64::from(factor) + area / 2) / area;
                    *pixel = u8::try_from(rounded).unwrap_or(u8::MAX);
                }
            }
        }
    }
}

pub(super) fn reduce(
    picture: &Picture,
    mut format: Format,
    target: Target,
    most: u32,
) -> Result<Picture, Refusal> {
    (format.width, format.height) = dimensions(format, target, most)?;
    format.luma_bits = 8;
    format.chroma_bits = 8;
    let mut output = Frame::new(format, Edges::default(), decode::MOST)?;
    match picture {
        Picture::Eight(frame) => filter(frame, &mut output),
        Picture::Sixteen(frame) => filter(frame, &mut output),
    }
    Ok(output.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use media_picture::Layout;

    #[test]
    fn dimensions_use_the_width_that_will_be_encoded() {
        let size =
            |w, h, target, most| dimensions(Format::new(w, h, Layout::Yuv420, 8), target, most);
        assert_eq!(size(160, 90, Target::H264, 81), Ok((80, 46)));
        assert_eq!(size(160, 90, Target::Av1, 81), Ok((81, 46)));
        assert_eq!(size(8, 5, Target::Av1, 4), Ok((4, 3)));
        assert_eq!(size(100, 3, Target::H264, 99), Ok((98, 2)));
        assert_eq!(size(640, 2, Target::H264, 2), Ok((2, 2)));
        assert_eq!(size(640, 1, Target::Av1, 1), Ok((1, 1)));
        assert!(size(640, 1, Target::H264, 2).is_err());
        assert_eq!(size(7, 8, Target::H264, 1), Err(Refusal::VideoWidth));
    }

    #[test]
    fn two_by_two_chroma_impulse_is_sampled_at_its_signaled_position() {
        // Halving each dimension gives the first cell 1/2 of a centered
        // average, 5/8 on a leading edge and 3/8 on a trailing edge.
        for (siting, expected) in [
            (Siting::Unspecified, 60),
            (Siting::Left, 60),
            (Siting::Center, 48),
            (Siting::TopLeft, 75),
            (Siting::Top, 60),
            (Siting::BottomLeft, 45),
            (Siting::Bottom, 36),
        ] {
            let mut format = Format::new(4, 4, Layout::Yuv420, 8);
            format.siting = siting;
            let border = Edges {
                top: 2,
                left: 2,
                right: 2,
                bottom: 2,
            };
            let mut frame = Frame::<u8>::new(format, border, 256).unwrap();
            for p in 0..3 {
                frame.stored_mut(p).into_samples().fill(255);
            }
            for row in frame.stored_mut(0).rows_mut().skip(2).take(4) {
                row[2..6].fill(7);
            }
            for (row, value) in frame.stored_mut(1).rows_mut().skip(1).zip([192, 0]) {
                row[1..3].copy_from_slice(&[value, 0]);
            }
            let Picture::Eight(out) = reduce(&frame.into(), format, Target::H264, 2).unwrap()
            else {
                panic!()
            };
            assert_eq!(out.format().siting, siting);
            assert_eq!(out.plane(0).samples(), &[7; 4]);
            assert_eq!(out.plane(1).samples(), &[expected], "{siting:?}");
            assert_eq!(out.plane(2).samples(), &[255]);
        }
    }

    #[test]
    fn both_axes_and_precision_are_rounded_only_once() {
        for (range, expected) in [(Range::Limited, 1), (Range::Full, 0)] {
            let mut format = Format::new(6, 2, Layout::Yuv420, 10);
            format.color.range = range;
            let mut frame = Frame::<u16>::new(format, Edges::default(), 128).unwrap();
            frame
                .stored_mut(0)
                .into_samples()
                .copy_from_slice(&[1, 3, 0, 1, 1023, 1023, 1, 3, 2, 3, 1023, 1023]);
            let Picture::Eight(out) = reduce(&frame.into(), format, Target::Av1, 3).unwrap() else {
                panic!()
            };
            assert_eq!(out.plane(0).samples(), &[expected, 0, 255]);
        }
    }

    #[test]
    fn successive_strips_use_their_own_columns() {
        let mut format = Format::new(1545, 3, Layout::Yuv420, 16);
        format.color.range = Range::Full;
        let mut frame = Frame::<u16>::new(format, Edges::default(), 1 << 15).unwrap();
        let expected: Vec<u8> = (0..=250).cycle().take(515).collect();
        for row in frame.stored_mut(0).rows_mut() {
            for (part, value) in row.as_chunks_mut::<3>().0.iter_mut().zip(&expected) {
                part.fill(u16::from(*value) * 257);
            }
        }
        frame.stored_mut(2).into_samples().fill(u16::MAX);
        let Picture::Eight(out) = reduce(&frame.into(), format, Target::Av1, 515).unwrap() else {
            panic!()
        };
        assert_eq!(out.plane(0).samples(), expected);
        assert_eq!(out.plane(1).samples(), &[0; 258]);
        assert_eq!(out.plane(2).samples(), &[255; 258]);
    }

    #[test]
    fn odd_edges_extend_the_last_cell_and_every_interval_has_full_weight() {
        for input in 2..=35_u32 {
            for output in 1..input {
                for offset in -1..=1 {
                    let axis = Axis::new(input, output, offset);
                    let count = input.div_ceil(2) as usize;
                    for x in 0..output.div_ceil(2) as usize {
                        let mut sum = 0;
                        for (i, weight) in axis.weights(x, count) {
                            assert!(i < count && weight > 0);
                            sum += weight;
                        }
                        assert_eq!(sum, 4 * u64::from(input));
                    }
                }
            }
        }
        let axis = Axis::new(5, 3, -1);
        assert_eq!(axis.weights(0, 3).collect::<Vec<_>>(), [(0, 14), (1, 6)]);
        assert_eq!(axis.weights(1, 3).collect::<Vec<_>>(), [(1, 6), (2, 14)]);
    }
}
