//! Inter coding units, prediction partitions and motion syntax
//! (7.3.8.5, 7.3.8.6, 7.3.8.9 and tables 9-45 through 9-48).

use media_picture::Sample;

use super::map::{Motion, Vector};
use super::tree::Trees;
use super::{Block, Cabac};
use crate::{Error, Prediction, SequenceSet};

/// A rectangular prediction block, in luma samples.
#[derive(Clone, Copy)]
pub(super) struct Part {
    /// Horizontal coordinate of the left edge.
    pub(super) x: usize,

    /// Vertical coordinate of the top edge.
    pub(super) y: usize,

    /// Width.
    pub(super) w: usize,

    /// Height.
    pub(super) h: usize,
}

impl From<Block> for Part {
    fn from(area: Block) -> Self {
        Self {
            x: area.x,
            y: area.y,
            w: area.side(),
            h: area.side(),
        }
    }
}

impl Cabac<'_, '_> {
    /// Partition rectangles in decoding order. For asymmetric modes the
    /// last bypass bin selects the larger of two possible first parts.
    fn partitions(
        &mut self,
        s: &SequenceSet,
        area: Block,
        skip: bool,
    ) -> Result<([Part; 4], usize), Error> {
        let mut parts = [Part::from(area); 4];
        let states = &mut self.ctx.partition;
        if skip || self.bins.bin(&mut states[0])? {
            return Ok((parts, 1));
        }
        let rows = self.bins.bin(&mut states[1])?;
        let minimum = area.log == s.blocks.min_cb;
        if minimum && !rows && area.log > 3 && !self.bins.bin(&mut states[2])? {
            return Ok((area.quarters().map(Part::from), 4));
        }
        let n = area.side();
        let first = if !minimum && s.amp_enabled && !self.bins.bin(&mut states[3])? {
            if self.bins.bypass()? {
                3 * n / 4
            } else {
                n / 4
            }
        } else {
            n / 2
        };
        if rows {
            parts[0].h = first;
            parts[1].y += first;
            parts[1].h -= first;
        } else {
            parts[0].w = first;
            parts[1].x += first;
            parts[1].w -= first;
        }
        Ok((parts, 2))
    }

    fn merge_index(&mut self, max: u8) -> Result<usize, Error> {
        if max == 1 || !self.bins.bin(&mut self.ctx.merge_index)? {
            return Ok(0);
        }
        let mut i = 1;
        while i + 1 < max && self.bins.bypass()? {
            i += 1;
        }
        Ok(usize::from(i))
    }

    fn direction(&mut self, part: Part, depth: u8, bi: bool) -> Result<[bool; 2], Error> {
        if !bi {
            return Ok([true, false]);
        }
        if part.w + part.h != 12 && self.bins.bin(&mut self.ctx.direction[usize::from(depth)])? {
            return Ok([true; 2]);
        }
        let second = self.bins.bin(&mut self.ctx.direction[4])?;
        Ok([!second, second])
    }

    fn reference_index(&mut self, count: u8) -> Result<u8, Error> {
        let mut i = 0;
        while i + 1 < count {
            let next = if i < 2 {
                self.bins.bin(&mut self.ctx.reference[usize::from(i)])?
            } else {
                self.bins.bypass()?
            };
            if !next {
                break;
            }
            i += 1;
        }
        Ok(i)
    }

    fn difference(&mut self) -> Result<[i16; 2], Error> {
        let mut values = [0i16; 2];
        for v in &mut values {
            *v = i16::from(self.bins.bin(&mut self.ctx.motion[0])?);
        }
        for v in &mut values {
            if *v != 0 && self.bins.bin(&mut self.ctx.motion[1])? {
                *v = 2;
            }
        }
        for v in &mut values {
            if *v == 0 {
                continue;
            }
            let magnitude = if *v == 2 {
                // Order-one Exp-Golomb plus two cancels the prefix bias.
                let mut width = 1;
                while self.bins.bypass()? {
                    width += 1;
                    if width > 15 {
                        return Err(Error::Value("abs_mvd_minus2"));
                    }
                }
                (1 << width) + self.bins.bits(width)?.cast_signed()
            } else {
                1
            };
            let signed = if self.bins.bypass()? {
                -magnitude
            } else {
                magnitude
            };
            *v = i16::try_from(signed).map_err(|_| Error::Value("MvdLX"))?;
        }
        Ok(values)
    }
}

impl<S: Sample> Trees<'_, '_, '_, S> {
    /// Write every prediction before decoding the transform tree, whose
    /// blocks need not follow the prediction boundaries. Return whether
    /// prediction is partitioned and whether a residual tree follows.
    pub(super) fn inter(
        &mut self,
        area: Block,
        skipped: bool,
        prediction: &Prediction,
    ) -> Result<(bool, bool), Error> {
        let (parts, count) = self.cabac.partitions(self.sets.sequence, area, skipped)?;
        let mut inferred = false;
        for &part in &parts[..count] {
            let merged = skipped || self.cabac.bins.bin(&mut self.cabac.ctx.merge)?;
            let motion = if merged {
                inferred = count == 1;
                let index = self.cabac.merge_index(prediction.max_merge)?;
                let mut motion = self.merge(area, part, prediction, index)?;
                if part.w + part.h == 12 && motion[0].is_some() {
                    motion[1] = None;
                }
                motion
            } else {
                self.explicit(area, part, prediction)?
            };

            // IdenticalMvs compares the reference pictures when both
            // displacements coincide (8-103), in that direction.
            if let [Some(left), Some(right)] = motion
                && left.mv == right.mv
            {
                self.lists.distance(left.slot, right.slot)?;
            }
            self.predict(part, prediction, motion);
            self.map.set_motion(part.x, part.y, part.w, part.h, motion);
        }
        self.map.update(area, |cell| {
            cell.mode = 1;
            cell.skipped = skipped;
            cell.ready = 7;
            cell.transform = area.log;
        });
        let root = !skipped && (inferred || self.cabac.bins.bin(&mut self.cabac.ctx.root)?);
        Ok((count != 1, root))
    }

    fn explicit(
        &mut self,
        area: Block,
        part: Part,
        prediction: &Prediction,
    ) -> Result<Motion, Error> {
        let direction =
            self.cabac
                .direction(part, self.map.log - area.log, prediction.active[1] != 0)?;
        let mut motion = [None; 2];
        for (list, enabled) in direction.into_iter().enumerate() {
            if !enabled {
                continue;
            }
            let index = self.cabac.reference_index(prediction.active[list])?;
            let slot = self.lists.slots[list][usize::from(index)];
            let diff = if list == 1 && direction[0] && prediction.zero_mvd_l1 {
                [0; 2]
            } else {
                self.cabac.difference()?
            };
            let second = self.cabac.bins.bin(&mut self.cabac.ctx.predictor)?;
            let base = self.predictor(part, prediction, list, slot, second)?;
            let mv = core::array::from_fn(|i| base[i].wrapping_add(diff[i]));
            motion[list] = Some(Vector { mv, index, slot });
        }
        Ok(motion)
    }
}
