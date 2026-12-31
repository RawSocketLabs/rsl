//! Transform coefficients in reverse scan order (7.3.8.11, 9.3.3.11,
//! 9.3.4.2.3 through 9.3.4.2.7).

use media_picture::Layout;

use super::arithmetic::{Arithmetic, Context};
use super::{Cabac, Transform};
use crate::{Error, Resolved};

/// Processing applied after decoding the signed levels.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Residual {
    /// The coefficients represent scaled samples directly.
    pub(super) skip: bool,

    /// Stride of a previous residual sample in differential coding.
    pub(super) predictor: Option<usize>,
}

/// Scan from low to high frequencies and its inverse. Both the group
/// positions and the coefficients within a group use these orders.
struct Scan {
    /// Coordinates by scan position.
    order: [(u8, u8); 64],

    /// Scan position by coordinate on an 8-wide grid.
    position: [u8; 64],
}

impl Scan {
    const fn new(log: usize, kind: usize) -> Self {
        let side = 1usize << log;
        let mut order = [(0, 0); 64];
        let mut position = [0; 64];
        let mut i = 0usize;
        let mut sum = 0usize;
        while sum < 2 * side - 1 {
            let mut col = (sum + 1).saturating_sub(side);
            while col <= sum && col < side {
                let (x, y) = match kind {
                    0 => (col, sum - col),
                    1 => (i % side, i / side),
                    _ => (i / side, i % side),
                };
                order[i] = (x.to_le_bytes()[0], y.to_le_bytes()[0]);
                position[y * 8 + x] = i.to_le_bytes()[0];
                i += 1;
                col += 1;
            }
            sum += 1;
        }
        Self { order, position }
    }

    fn get(&self, i: usize) -> (usize, usize) {
        let (x, y) = self.order[i];
        (usize::from(x), usize::from(y))
    }

    fn index(&self, x: usize, y: usize) -> usize {
        usize::from(self.position[y * 8 + x])
    }
}

static SCANS: [[Scan; 4]; 3] = [
    [
        Scan::new(0, 0),
        Scan::new(1, 0),
        Scan::new(2, 0),
        Scan::new(3, 0),
    ],
    [
        Scan::new(0, 1),
        Scan::new(1, 1),
        Scan::new(2, 1),
        Scan::new(3, 1),
    ],
    [
        Scan::new(0, 2),
        Scan::new(1, 2),
        Scan::new(2, 2),
        Scan::new(3, 2),
    ],
];

impl Transform {
    fn scan(self, layout: Layout) -> usize {
        let log = self.area.log;
        if log == 2 || (log == 3 && (self.component == 0 || layout == Layout::Yuv444)) {
            match self.mode {
                Some(6..=14) => 2,
                Some(22..=30) => 1,
                _ => 0,
            }
        } else {
            0
        }
    }
}

impl Arithmetic<'_> {
    fn prefix(
        &mut self,
        states: &mut [Context; 18],
        log: usize,
        chroma: bool,
    ) -> Result<usize, Error> {
        let (offset, shift) = if chroma {
            (15, log - 2)
        } else {
            (3 * (log - 2) + ((log - 1) >> 2), (log + 1) >> 2)
        };
        let mut value = 0;
        while value < 2 * log - 1 && self.bin(&mut states[offset + (value >> shift)])? {
            value += 1;
        }
        Ok(value)
    }

    fn coordinate(&mut self, prefix: usize) -> Result<usize, Error> {
        if prefix < 4 {
            return Ok(prefix);
        }
        let n = (prefix >> 1) - 1;
        Ok(((2 + (prefix & 1)) << n) + self.bits(u32::from(n.to_le_bytes()[0]))? as usize)
    }

    /// Truncated Rice up to four unary ones. The escape continues with
    /// order rice+1 Exp-Golomb, possibly with a fixed terminal suffix.
    fn remaining(&mut self, rice: u32, range: u32, extended: bool) -> Result<u32, Error> {
        let mut ones = 0;
        while ones < 4 {
            if !self.bypass()? {
                return Ok((ones << rice) + self.bits(rice)?);
            }
            ones += 1;
        }
        let limit = if extended { 28 - range } else { range };
        let mut extra = 0;
        while extra < limit && self.bypass()? {
            extra += 1;
        }

        // Any larger prefix already exceeds the signed coefficient range.
        if extra + rice + 1 > range {
            return Err(Error::Value("coeff_abs_level_remaining"));
        }
        let width = if extended && extra == limit {
            range
        } else {
            extra + rice + 1
        };
        Ok(((2 + (2 << extra)) << rice) + self.bits(width)?)
    }
}

/// Context selection for a single transform.
struct Significance {
    /// Offset for chroma (27) or luma (0).
    plane: usize,

    /// First context for non-DC locations, by size and scan.
    base: usize,

    /// Fixed context for skipped transforms using range extensions.
    fixed: Option<usize>,
}

impl Significance {
    fn new(log: usize, chroma: bool, scan: usize, skip_context: bool) -> Self {
        let plane = if chroma { 27 } else { 0 };
        let base = match (log, chroma, scan) {
            (2, _, _) => 0,
            (3, true, _) | (3, false, 0) => 9,
            (3, false, _) => 15,
            (_, true, _) => 12,
            _ => 21,
        };
        Self {
            plane,
            base,
            fixed: skip_context.then_some(42 + usize::from(chroma)),
        }
    }

    fn index(&self, group: usize, neighbors: usize, x: usize, y: usize) -> usize {
        const MAP: [usize; 15] = [0, 1, 4, 5, 2, 3, 4, 5, 6, 6, 8, 8, 7, 7, 8];
        if let Some(ctx) = self.fixed {
            return ctx;
        }
        if self.base == 0 {
            // The last position of a 4x4 transform is always inferred.
            return self.plane + MAP[4 * y + x];
        }
        if group == 0 && x + y == 0 {
            return self.plane;
        }
        let local = match neighbors {
            0 => match x + y {
                0 => 2,
                1 | 2 => 1,
                _ => 0,
            },
            1 => 2usize.saturating_sub(y),
            2 => 2usize.saturating_sub(x),
            _ => 2,
        };
        self.plane + self.base + local + 3 * usize::from(self.plane == 0 && group != 0)
    }
}

/// One list of nonzero locations, already in reverse coefficient order.
#[derive(Default)]
struct Group {
    /// Raster offsets within the whole transform.
    positions: [usize; 16],

    /// Length of the populated prefix.
    count: usize,

    /// Earliest nonzero scan position.
    first: usize,

    /// Latest nonzero scan position.
    last: usize,
}

impl Group {
    fn add(&mut self, i: usize, position: usize) {
        if self.count == 0 {
            self.last = i;
        }
        self.first = i;
        self.positions[self.count] = position;
        self.count += 1;
    }
}

/// Adaptation and sign recovery shared by all groups in one transform.
struct Levels<'a> {
    /// Statistics for this plane and transform type, if enabled.
    statistic: Option<&'a mut u8>,

    /// Magnitude bits allowed for the final signed level.
    range: u32,

    /// Range extension tools controlling escape length and alignment.
    tools: Option<crate::RangeExtension>,

    /// Recover the last sign from the parity of the absolute levels.
    hide: bool,

    /// Whether an earlier group contained a greater-than-one flag of one.
    previous: bool,
}

impl Levels<'_> {
    fn decode(
        &mut self,
        bins: &mut Arithmetic<'_>,
        one: &mut [Context; 24],
        two: &mut [Context; 6],
        set: usize,
        group: &Group,
        out: &mut [i32],
    ) -> Result<(), Error> {
        let set = set + usize::from(self.previous);
        let mut bases = [1u32; 16];
        let mut first = None;
        let mut state = 1;
        let mut escape = group.count > 8;
        for (i, base) in bases.iter_mut().enumerate().take(group.count.min(8)) {
            if bins.bin(&mut one[4 * set + state])? {
                *base = 2;
                if first.is_none() {
                    first = Some(i);
                } else {
                    escape = true;
                }
                state = 0;
            } else if state > 0 {
                state = (state + 1).min(3);
            }
        }
        self.previous = state == 0;
        if let Some(i) = first
            && bins.bin(&mut two[set])?
        {
            bases[i] = 3;
            escape = true;
        }
        if escape && self.tools.is_some_and(|r| r.cabac_bypass_alignment) {
            bins.align_bypass()?;
        }
        let hide = self.hide && group.last - group.first > 3;
        let n = group.count - usize::from(hide);
        let signs = bins.bits(u32::from(n.to_le_bytes()[0]))?;
        let mut parity = 0;
        let mut rice = self
            .statistic
            .as_deref()
            .map_or(0, |stat| u32::from(*stat >> 2));
        let persistent = self.statistic.is_some();
        let mut adapt = self.statistic.as_deref_mut();
        for (i, &base) in bases.iter().enumerate().take(group.count) {
            let mut level = base;
            if i >= 8 || base == 3 || (base == 2 && Some(i) != first) {
                let rest = bins.remaining(
                    rice,
                    self.range,
                    self.tools.is_some_and(|r| r.extended_precision),
                )?;
                if let Some(stat) = adapt.take() {
                    if rest >= 3 << rice {
                        *stat += 1;
                    } else if 2 * rest < 1 << rice {
                        *stat = stat.saturating_sub(1);
                    }
                }
                level += rest;
                if level > 3 << rice && (rice < 4 || persistent) {
                    rice += 1;
                }
            }
            parity ^= level;
            let negative = if i == n {
                parity & 1 != 0
            } else {
                (signs >> (n - 1 - i)) & 1 != 0
            };
            if level > (1 << self.range) - u32::from(!negative) {
                return Err(Error::Value("TransCoeffLevel"));
            }
            let value = level.cast_signed();
            out[group.positions[i]] = if negative { -value } else { value };
        }
        Ok(())
    }
}

impl Cabac<'_, '_> {
    /// Differential residual coding runs horizontally or vertically on
    /// samples that bypass the transform. Only inter signals the axis.
    fn rdpcm(
        &mut self,
        block: Transform,
        direct: bool,
        range: Option<crate::RangeExtension>,
    ) -> Result<Option<usize>, Error> {
        let side = block.area.side();
        let chroma = block.component != 0;
        let predictor = if direct
            && block.mode.is_none()
            && range.is_some_and(|r| r.explicit_rdpcm)
            && self.bins.bin(&mut self.ctx.rdpcm[usize::from(chroma)])?
        {
            Some(
                if self.bins.bin(&mut self.ctx.vertical[usize::from(chroma)])? {
                    side
                } else {
                    1
                },
            )
        } else if direct && range.is_some_and(|r| r.implicit_rdpcm) {
            match block.mode {
                Some(10) => Some(1),
                Some(26) => Some(side),
                _ => None,
            }
        } else {
            None
        };
        Ok(predictor)
    }

    /// Decodes one coded block. Both zero groups and omitted coefficients
    /// overwrite any samples left in the reusable scratch space.
    pub(super) fn residual(
        &mut self,
        sets: &Resolved<'_>,
        block: Transform,
        out: &mut [i32],
    ) -> Result<Residual, Error> {
        let sps = sets.sequence;
        let pps = sets.picture;
        let range = sps.range;
        let log = usize::from(block.area.log);
        let side = 1usize << log;
        out[..side * side].fill(0);
        let chroma = block.component != 0;
        let skip = !block.bypass
            && pps.transform_skip
            && block.area.log <= pps.range.as_ref().map_or(2, |r| r.log2_max_transform_skip)
            && self
                .bins
                .bin(&mut self.ctx.transform_skip[usize::from(chroma)])?;
        let direct = skip || block.bypass;
        let predictor = self.rdpcm(block, direct, range)?;
        let scan = block.scan(sps.layout);
        let groups = &SCANS[scan][log - 2];
        let inner = &SCANS[scan][2];
        let px = self.bins.prefix(&mut self.ctx.last_x, log, chroma)?;
        let py = self.bins.prefix(&mut self.ctx.last_y, log, chroma)?;
        let mut x = self.bins.coordinate(px)?;
        let mut y = self.bins.coordinate(py)?;
        if scan == 2 {
            core::mem::swap(&mut x, &mut y);
        }
        let last_group = groups.index(x >> 2, y >> 2);
        let last = inner.index(x & 3, y & 3);
        let significance = Significance::new(
            log,
            chroma,
            scan,
            direct && range.is_some_and(|r| r.transform_skip_context),
        );
        let rice_index = 2 * usize::from(!chroma) + usize::from(direct);
        let mut levels = Levels {
            statistic: range
                .is_some_and(|r| r.persistent_rice_adaptation)
                .then_some(&mut self.ctx.rice[rice_index]),
            range: u32::from(block.range(sps)),
            tools: range,
            hide: pps.sign_hiding && !block.bypass && predictor.is_none(),
            previous: false,
        };

        // A zero border supplies right and lower neighbors for up to 8x8 groups.
        let mut coded = [0usize; 81];
        for group in (0..=last_group).rev() {
            let (gx, gy) = groups.get(group);
            let index = gy * 9 + gx;
            let neighbors = coded[index + 1] + 2 * coded[index + 9];
            let middle = group > 0 && group != last_group;
            let ctx = 2 * usize::from(chroma) + usize::from(neighbors != 0);
            if middle && !self.bins.bin(&mut self.ctx.group[ctx])? {
                continue;
            }
            coded[index] = 1;
            let start = 4 * (gy * side + gx);
            let mut significant = Group::default();
            let end = if group == last_group {
                significant.add(last, y * side + x);
                last
            } else {
                16
            };
            for i in (0..end).rev() {
                let (cx, cy) = inner.get(i);
                let implicit = middle && i == 0 && significant.count == 0;
                if implicit
                    || self.bins.bin(
                        &mut self.ctx.significant[significance.index(group, neighbors, cx, cy)],
                    )?
                {
                    significant.add(i, start + cy * side + cx);
                }
            }
            if significant.count > 0 {
                let set = if chroma {
                    4
                } else {
                    2 * usize::from(group != 0)
                };
                levels.decode(
                    &mut self.bins,
                    &mut self.ctx.greater_one,
                    &mut self.ctx.greater_two,
                    set,
                    &significant,
                    out,
                )?;
            }
        }
        Ok(Residual { skip, predictor })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_are_bijections_with_the_origin_first() {
        for scans in &SCANS {
            for (log, scan) in scans.iter().enumerate() {
                assert_eq!(scan.get(0), (0, 0));
                for i in 0..1 << (log * 2) {
                    let (x, y) = scan.get(i);
                    assert!(x < 1 << log && y < 1 << log);
                    assert_eq!(scan.index(x, y), i);
                }
            }
        }
        assert_eq!(
            &SCANS[0][2].order[..6],
            &[(0, 0), (0, 1), (1, 0), (0, 2), (1, 1), (2, 0)]
        );
        assert_eq!(SCANS[1][2].get(7), (3, 1));
        assert_eq!(SCANS[2][2].get(7), (1, 3));
    }

    #[test]
    fn truncated_rice_escapes_are_bounded() {
        let mut bins = Arithmetic::new(&[0xfe, 0xff, 0xff, 0xff, 0xff, 0xff]).unwrap();
        assert!(matches!(bins.remaining(0, 15, false), Err(Error::Value(_))));
        let mut bins = Arithmetic::new(&[0; 6]).unwrap();
        assert_eq!(bins.remaining(4, 15, true), Ok(0));
    }
}
