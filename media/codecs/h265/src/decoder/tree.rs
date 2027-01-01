//! Coding and transform quadtrees (7.3.8.4 through 7.3.8.10).

use media_picture::{Frame, Layout, Sample};

use super::buffer::Lists;
use super::interpolation::Samples;
use super::intra::Modes;
use super::map::Map;
use super::quantizer::Quantizer;
use super::{Block, Cabac, Transform};
use crate::{Error, Pcm, Resolved, ScalingLists, Slice};

/// Packed component blocks, reused across coding units. Chroma can use
/// the luma residual before addition to the prediction and clipping.
pub(super) struct Scratch {
    /// Residual of the most recent luma block.
    luma: [i32; 1024],

    /// Residual of one chroma component.
    chroma: [i32; 1024],

    /// Reusable filtered samples for inter prediction.
    pub(super) samples: Samples,

    /// Predicted intra sample values.
    prediction: [i32; 1024],
}

impl Scratch {
    pub(super) fn new() -> Self {
        Self {
            luma: [0; 1024],
            chroma: [0; 1024],
            samples: Samples::new(),
            prediction: [0; 1024],
        }
    }
}

/// A subset may hold one coding unit or a whole picture. The caller
/// handles entropy restarts and carries the final QP across segments.
pub(super) struct Trees<'a, 'data, 'sets, S> {
    /// Current arithmetic decoder and adaptive contexts.
    pub(super) cabac: Cabac<'data, 'a>,

    /// Active parameter sets for the picture.
    pub(super) sets: &'a Resolved<'sets>,

    /// Inherited or explicit slice header.
    pub(super) slice: &'a Slice,

    /// Slice-local reference lists in the decoded picture buffer.
    pub(super) lists: &'a Lists<'a>,

    /// Scaling lists after applying picture overrides and defaults.
    pub(super) scaling: Option<&'a ScalingLists>,

    /// Quantizer groups in the current CTB.
    pub(super) qp: Quantizer,

    /// Samples under construction, before loop filters.
    pub(super) frame: &'a mut Frame<S>,

    /// Prediction, block boundary and filter information.
    pub(super) map: &'a mut Map,

    /// Reusable transform workspace.
    pub(super) scratch: &'a mut Scratch,
}

/// One coding unit, shared by all descendant transform units.
struct Coding {
    /// The coding unit has more than one prediction partition.
    split: bool,

    /// Bypass scaling and inverse transforms.
    bypass: bool,

    /// Intra directions in quadrant order. Inter blocks predict directly into the frame.
    modes: Option<[Modes; 4]>,
}

/// A pair of flags per chroma component. Only 4:2:2 has a second,
/// lower block corresponding to a single square of luma.
type Chroma = [[bool; 2]; 2];

impl<S: Sample> Trees<'_, '_, '_, S> {
    pub(super) fn coding(&mut self, area: Block) -> Result<(), Error> {
        let s = self.sets.sequence;
        let split = if area.log <= s.blocks.min_cb {
            false
        } else if area.x + area.side() > s.width as usize
            || area.y + area.side() > s.height as usize
        {
            true
        } else {
            let ctx = self
                .map
                .neighbors(area)
                .into_iter()
                .flatten()
                .filter(|cell| cell.coding < area.log)
                .count();
            self.cabac.bins.bin(&mut self.cabac.ctx.split[ctx])?
        };
        if split {
            for part in area.quarters() {
                if part.x < s.width as usize && part.y < s.height as usize {
                    self.coding(part)?;
                }
            }
            return Ok(());
        }
        self.qp.begin(self.sets, self.slice, self.map, area);
        let bypass = self.sets.picture.transquant_bypass
            && self.cabac.bins.bin(&mut self.cabac.ctx.bypass)?;
        self.map.update(area, |cell| {
            cell.coding = area.log;
            cell.protected = bypass;
        });
        let chroma = [[s.layout != Layout::Gray, false]; 2];
        let inter = self.slice.prediction.as_ref();
        let skipped = if inter.is_some() {
            let ctx = self
                .map
                .neighbors(area)
                .into_iter()
                .flatten()
                .filter(|c| c.skipped)
                .count();
            self.cabac.bins.bin(&mut self.cabac.ctx.skip[ctx])?
        } else {
            false
        };
        if let Some(prediction) = inter
            && (skipped || !self.cabac.bins.bin(&mut self.cabac.ctx.intra)?)
        {
            let (split, root) = self.inter(area, skipped, prediction)?;
            if root {
                self.transform(
                    &Coding {
                        split,
                        bypass,
                        modes: None,
                    },
                    area,
                    0,
                    0,
                    chroma,
                )?;
            }
        } else {
            let split = area.log == s.blocks.min_cb
                && !self.cabac.bins.bin(&mut self.cabac.ctx.partition[0])?;
            if !split
                && let Some(pcm) = s.pcm
                && (pcm.min_cb..=pcm.max_cb).contains(&area.log)
                && self.cabac.bins.terminate()?
            {
                self.pcm(area, pcm)?;
            } else {
                let modes = self.cabac.modes(area, split, s.layout, self.map)?;
                let coding = Coding {
                    split,
                    bypass,
                    modes: Some(modes),
                };
                self.transform(&coding, area, 0, 0, chroma)?;
            }
        }
        self.map.update(area, |cell| cell.qp = self.qp.value);
        Ok(())
    }

    fn pcm(&mut self, area: Block, pcm: Pcm) -> Result<(), Error> {
        let s = self.sets.sequence;
        for c in 0..s.layout.planes() {
            let (sx, sy) = s.layout.step(c);
            let (sx, sy) = (sx as usize, sy as usize);
            let (bits, depth) = if c == 0 {
                (pcm.luma_bits, s.luma_bits)
            } else {
                (pcm.chroma_bits, s.chroma_bits)
            };
            let plane = self.frame.stored_mut(c);
            let stride = plane.stride();
            let data = plane.into_samples();
            for y in area.y / sy..(area.y + area.side()) / sy {
                let start = y * stride + area.x / sx;
                for v in &mut data[start..start + area.side() / sx] {
                    let raw = self.cabac.bins.read(u32::from(bits))? << (depth - bits);
                    *v = sample(raw);
                }
            }
        }
        self.map.update(area, |cell| {
            cell.mode = 1;
            cell.ready = 7;
            cell.transform = area.log;
            cell.protected |= pcm.loop_filter_disabled;
        });
        self.cabac.bins.restart()
    }

    fn transform(
        &mut self,
        cu: &Coding,
        area: Block,
        depth: u8,
        part: usize,
        mut flags: Chroma,
    ) -> Result<(), Error> {
        let s = self.sets.sequence;
        let blocks = s.blocks;
        let intra = cu.modes.is_some();
        let max_depth = if intra {
            blocks.intra_depth + u8::from(cu.split)
        } else {
            blocks.inter_depth
        };
        let inferred = cu.split && depth == 0 && (intra || max_depth == 0);
        let split = if area.log > blocks.max_tb || inferred {
            true
        } else if area.log > blocks.min_tb && depth < max_depth {
            self.cabac
                .bins
                .bin(&mut self.cabac.ctx.split_transform[usize::from(5 - area.log)])?
        } else {
            false
        };
        if area.log > 2 || s.layout == Layout::Yuv444 {
            for pair in &mut flags {
                if pair[0] {
                    let state = &mut self.cabac.ctx.chroma[usize::from(depth)];
                    pair[0] = self.cabac.bins.bin(state)?;
                    pair[1] = s.layout == Layout::Yuv422
                        && (!split || area.log == 3)
                        && self.cabac.bins.bin(state)?;
                }
            }
        }
        if split {
            for (index, child) in area.quarters().into_iter().enumerate() {
                let part = if cu.split && depth == 0 { index } else { part };
                self.transform(cu, child, depth + 1, part, flags)?;
            }
            return Ok(());
        }
        let chroma = flags.iter().flatten().any(|&f| f);
        let luma = (!intra && depth == 0 && !chroma)
            || self
                .cabac
                .bins
                .bin(&mut self.cabac.ctx.luma[usize::from(depth == 0)])?;
        if luma || chroma {
            self.qp
                .update(&mut self.cabac, self.sets, chroma && !cu.bypass)?;
        }
        let modes = cu.modes.map(|m| m[part]);
        self.component(
            Transform {
                area,
                component: 0,
                mode: modes.map(|m| m.luma),
                bypass: cu.bypass,
            },
            luma,
            0,
        )?;
        self.map.update(area, |cell| {
            cell.transform = area.log;
            cell.coded = luma;
        });
        if s.layout == Layout::Gray {
            return Ok(());
        }

        // Four sub-8×8 luma transforms share their parent's chroma blocks.
        // Those blocks follow the last child, including both halves of 4:2:2.
        let small = area.log == 2 && s.layout != Layout::Yuv444;
        if small && (area.x & 4 == 0 || area.y & 4 == 0) {
            return Ok(());
        }
        let (sx, sy) = s.layout.step(1);
        let log = (area.log - u8::from(sx == 2)).max(2);
        let x = (area.x & if small { !7 } else { usize::MAX }) / sx as usize;
        let y = (area.y & if small { !7 } else { usize::MAX }) / sy as usize;
        let cross = luma
            && modes.is_none_or(|m| m.derived)
            && self
                .sets
                .picture
                .range
                .as_ref()
                .is_some_and(|r| r.cross_component_prediction);
        for (plane, pair) in flags.iter().enumerate() {
            let scale = if cross { self.cabac.scale(plane)? } else { 0 };
            let count = 1 + usize::from(s.layout == Layout::Yuv422);
            for (i, &coded) in pair[..count].iter().enumerate() {
                let area = Block {
                    x,
                    y: y + (i << log),
                    log,
                };
                let block = Transform {
                    area,
                    component: plane + 1,
                    mode: modes.map(|m| m.chroma),
                    bypass: cu.bypass,
                };
                self.component(block, coded, scale)?;
            }
        }
        Ok(())
    }

    fn component(&mut self, block: Transform, coded: bool, scale: i32) -> Result<(), Error> {
        let c = block.component;
        let n = block.area.side();
        let s = self.sets.sequence;
        let values = if c == 0 {
            &mut self.scratch.luma
        } else {
            &mut self.scratch.chroma
        };
        if coded {
            let residual = self.cabac.residual(self.sets, block, values)?;
            let qp = self.qp.scaled(self.sets, self.slice, c);
            block.inverse(s, self.scaling, qp, residual, values);
        } else {
            values[..n * n].fill(0);
        }
        if scale != 0 {
            block.cross(s, scale, &self.scratch.luma, &mut self.scratch.chroma);
        }
        if block.mode.is_some() {
            block.intra(s, self.frame, self.map, &mut self.scratch.prediction);
        }
        let residual = if c == 0 {
            &self.scratch.luma
        } else {
            &self.scratch.chroma
        };
        let limit = (1 << block.depth(s)) - 1;
        let area = block.area;
        let plane = self.frame.stored_mut(c);
        let stride = plane.stride();
        let data = plane.into_samples();
        for y in 0..n {
            let start = (area.y + y) * stride + area.x;
            for (x, dst) in data[start..start + n].iter_mut().enumerate() {
                let i = y * n + x;
                let predicted = if block.mode.is_some() {
                    self.scratch.prediction[i]
                } else {
                    i32::from(Into::<u16>::into(*dst))
                };
                let value = (predicted + residual[i]).clamp(0, limit);
                *dst = sample(value.cast_unsigned());
            }
        }
        let (sx, sy) = s.layout.step(c);
        let (sx, sy) = (sx as usize, sy as usize);
        self.map
            .rectangle(area.x * sx, area.y * sy, n * sx, n * sy, |cell| {
                cell.ready |= 1 << c;
            });
        Ok(())
    }
}

/// The caller clips to the coded depth before storing.
pub(super) fn sample<S: Sample>(v: u32) -> S {
    let [a, b, ..] = v.to_le_bytes();
    S::try_from(u16::from_le_bytes([a, b])).expect("sample representation covers the coded depth")
}

impl Cabac<'_, '_> {
    fn scale(&mut self, plane: usize) -> Result<i32, Error> {
        let mut n = 0;
        while n < 4 && self.bins.bin(&mut self.ctx.scale[4 * plane + n])? {
            n += 1;
        }
        if n == 0 {
            return Ok(0);
        }
        let value = 1 << (n - 1);
        Ok(if self.bins.bin(&mut self.ctx.scale_sign[plane])? {
            -value
        } else {
            value
        })
    }
}
