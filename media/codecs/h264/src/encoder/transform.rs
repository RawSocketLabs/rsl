//! Forward transform, quantization and reconstruction using the decoder's scales.

use media_picture::Frame;

use crate::decoder::canvas::Canvas;
use crate::decoder::quantizer::Quantizer;
use crate::decoder::transform::{Scale, Scales, Scan, checked_back, hadamard_four, hadamard_two};

use super::prediction::Place;

/// Four by four frequencies in row order.
type Block = [i32; 16];

/// The prediction error of one macroblock. Each plane is in raster order.
pub(super) struct Frequencies {
    pub(super) luma: [Block; 16],
    pub(super) color: [[Block; 4]; 2],
}

/// Levels in scan order. Luma DC is separate for Intra16x16 only.
pub(super) struct Levels {
    pub(super) luma_dc: Option<Block>,
    pub(super) color_dc: [[i32; 4]; 2],
    pub(super) luma: [Block; 16],
    pub(super) color: [[Block; 4]; 2],
}

/// The two scales for a luma quantizer. Every scaling list is flat.
#[derive(Clone, Copy)]
pub(super) struct Steps<'a> {
    luma: Scale<'a, 16>,
    color: Scale<'a, 16>,
}

impl<'a> Steps<'a> {
    pub(super) fn new(scales: &'a Scales, qp: u8) -> Self {
        let q = Quantizer::new(qp.cast_signed(), 8, 8);
        Self {
            luma: scales.four(0, q.luma()),
            color: scales.four(1, q.color(0)),
        }
    }
}

impl Frequencies {
    /// Section 8.5.12.2 inverted up to a scale. Even rows have squared
    /// length 4. Odd rows have squared length 10 but are halved on inversion.
    pub(super) fn transform(block: Block) -> Block {
        fn columns(src: Block) -> Block {
            let mut out = [0; 16];
            for x in 0..4 {
                let a = src[x] + src[12 + x];
                let b = src[4 + x] + src[8 + x];
                let c = src[4 + x] - src[8 + x];
                let d = src[x] - src[12 + x];
                out[4 * x..][..4].copy_from_slice(&[a + b, 2 * d + c, a - b, d - 2 * c]);
            }
            out
        }
        columns(columns(block))
    }

    /// Round toward zero for the smallest signals. A little over half
    /// a step is needed to spend bits on a nonzero coefficient.
    fn quantize(value: i32, step: i32) -> i32 {
        value.signum() * ((value.abs() + step / 3) / step)
    }

    fn ac(block: Block, scale: Scale<'_, 16>, minimum: i32) -> Block {
        let mut levels = [0; 16];
        for (level, index) in levels.iter_mut().zip(Scan::FRAME.four).skip(1) {
            let at = usize::from(index);
            let norm = (4 + index % 2) * (4 + index / 4 % 2);
            let step = scale.level(1, at) * i32::from(norm);
            let q = Self::quantize(64 * block[at], step);
            if q.abs() >= minimum {
                *level = q;
            }
        }
        levels
    }

    /// The transform on DC levels is its own inverse up to factors of
    /// 16 and 4. Account for the extra halvings in 8.5.10 and 8.5.11.
    pub(super) fn levels(&self, steps: Steps<'_>, minimum: i32, intra: bool) -> Levels {
        let dc = steps.luma.level(1, 0);
        let luma_dc = intra.then(|| {
            let y = hadamard_four(self.luma.map(|block| block[0]));
            Scan::FRAME
                .four
                .map(|at| Self::quantize(y[usize::from(at)], dc))
        });
        let luma = self.luma.map(|block| {
            let mut coded = Self::ac(block, steps.luma, minimum);
            if !intra {
                coded[0] = Self::quantize(4 * block[0], dc);
            }
            coded
        });
        let dc = steps.color.level(1, 0);
        let color_dc = self.color.map(|plane| {
            let c = hadamard_two(plane.map(|block| block[0]));
            c.map(|value| Self::quantize(2 * value, dc))
        });
        Levels {
            luma_dc,
            color_dc,
            luma,
            color: self
                .color
                .map(|plane| plane.map(|block| Self::ac(block, steps.color, minimum))),
        }
    }
}

impl Levels {
    /// Put exactly what the decoder will see next to the next macroblock.
    pub(super) fn reconstruct(
        mut self,
        frame: &mut Frame<u8>,
        place: Place,
        steps: Steps<'_>,
    ) -> Option<()> {
        let dc = if let Some(whole) = self.luma_dc {
            let mut y = [0; 16];
            for (level, at) in whole.into_iter().zip(Scan::FRAME.four) {
                y[usize::from(at)] = level;
            }
            steps.luma.luma_dc(y)
        } else {
            self.luma.map(|block| steps.luma.level(block[0], 0))
        };

        // A retry needs the original prediction. Replace the levels
        // with residuals, then add them only when all three planes fit.
        Self::restore(steps.luma, &mut self.luma, dc)?;
        for i in 0..2 {
            let dc = steps.color.chroma_dc_four(self.color_dc[i]);
            Self::restore(steps.color, &mut self.color[i], dc)?;
        }
        let (canvas, at) = place.canvas(frame, 0);
        Self::add(canvas, at, &self.luma);
        for (i, blocks) in self.color.iter().enumerate() {
            let (canvas, at) = place.canvas(frame, i + 1);
            Self::add(canvas, at, blocks);
        }
        Some(())
    }

    fn restore<const N: usize>(
        scale: Scale<'_, 16>,
        blocks: &mut [Block; N],
        dc: [i32; N],
    ) -> Option<()> {
        for (i, block) in blocks.iter_mut().enumerate() {
            let mut scaled = [0; 16];
            scaled[0] = dc[i];
            for (&level, index) in block.iter().zip(Scan::FRAME.four).skip(1) {
                let target = usize::from(index);
                scaled[target] = scale.level(level, target);
            }
            *block = checked_back(scaled)?;
        }
        Some(())
    }

    fn add<const N: usize>(mut canvas: Canvas<'_, u8>, start: usize, blocks: &[Block; N]) {
        let width = if N == 16 { 4 } else { 2 };
        for (i, block) in blocks.iter().enumerate() {
            let at = start + (i / width) * 4 * canvas.stride + i % width * 4;
            canvas.add::<4>(at, block);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Scaling;
    use crate::decoder::transform::Transform;

    #[test]
    fn inverse_transform_leaves_room_for_rounding() {
        for (dc, valid) in [
            (-32_769, false),
            (-32_768, true),
            (32_735, true),
            (32_736, false),
        ] {
            let mut block = [0; 16];
            block[0] = dc;
            assert_eq!(checked_back(block).is_some(), valid);
        }
        let mut block = [0; 16];
        block[0] = 16_384;
        block[8] = 16_384;
        assert!(checked_back(block).is_none());
    }
    use core::array;

    #[test]
    fn the_basis_vectors_have_the_right_gain_in_both_directions() {
        let scales = Scales::new(&Scaling::FLAT);
        let steps = Steps::new(&scales, 0);
        for i in 0..16 {
            let values = array::from_fn(|at| if at == i { 127 } else { 0 });
            let f = Frequencies::transform(values);
            let ac = Frequencies::ac(f, steps.luma, 1);
            let mut recovered = [0; 16];
            recovered[0] = f[0] * 4;
            for (value, at) in ac.into_iter().zip(Scan::FRAME.four).skip(1) {
                recovered[usize::from(at)] = steps.luma.level(value, usize::from(at));
            }
            for (got, wanted) in recovered.back().into_iter().zip(values) {
                assert!(got.abs_diff(wanted) <= 1, "{got} for {wanted}");
            }
        }
    }
}
