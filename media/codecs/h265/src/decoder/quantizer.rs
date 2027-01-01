//! Quantization groups and their differential coding (8.6.1).

use media_picture::Layout;

use super::map::Map;
use super::{Block, Cabac};
use crate::{Error, Resolved, Slice};

/// Luma prediction and local chroma adjustments can have different
/// sharing depths. Each syntax element is read only on first use.
pub(super) struct Quantizer {
    /// Current luma QP before the bit depth offset.
    pub(super) value: i8,

    /// No luma delta decoded in this group yet.
    pending: bool,

    /// No chroma adjustment decoded in this chroma group yet.
    local: bool,

    /// Current adjustments for Cb and Cr.
    offsets: [i8; 2],
}

impl Quantizer {
    pub(super) fn new(value: i8) -> Self {
        Self {
            value,
            pending: false,
            local: false,
            offsets: [0; 2],
        }
    }

    /// Called at the start of each coding unit. A larger unsplit unit
    /// occupies one group even if smaller groups would be permitted.
    pub(super) fn begin(&mut self, sets: &Resolved<'_>, slice: &Slice, map: &Map, area: Block) {
        let qg = |depth: u8| (1usize << (map.log - depth)) - 1;
        if let Some(depth) = sets.picture.qp_delta_depth
            && (area.x | area.y) & qg(depth) == 0
        {
            let mask = (1usize << map.log) - 1;
            let left = if area.x & mask == 0 {
                self.value
            } else {
                map.cell(area.x - 1, area.y).qp
            };
            let above = if area.y & mask == 0 {
                self.value
            } else {
                map.cell(area.x, area.y - 1).qp
            };
            self.value = (left + above + 1) >> 1;
            self.pending = true;
        }
        if let Some(depth) = sets.picture.range.as_ref().and_then(|r| r.chroma_qp_depth)
            && (area.x | area.y) & qg(depth) == 0
        {
            self.local = slice.local_chroma_qp;
            self.offsets = [0; 2];
        }
    }

    /// A coded transform may carry the first delta for either group.
    pub(super) fn update(
        &mut self,
        cabac: &mut Cabac<'_, '_>,
        sets: &Resolved<'_>,
        chroma: bool,
    ) -> Result<(), Error> {
        if self.pending {
            self.pending = false;
            let offset = 6 * i16::from(sets.sequence.luma_bits - 8);
            let delta = cabac.qp_delta()?;
            if !(-(26 + offset / 2)..=25 + offset / 2).contains(&delta) {
                return Err(Error::Value("CuQpDeltaVal"));
            }
            let value = (i16::from(self.value) + delta + 52 + 2 * offset) % (52 + offset) - offset;
            self.value = i8::try_from(value).map_err(|_| Error::Value("QpY"))?;
        }
        if self.local && chroma {
            self.local = false;
            if cabac.bins.bin(&mut cabac.ctx.chroma_offset)? {
                let range = sets
                    .picture
                    .range
                    .as_ref()
                    .ok_or(Error::Value("chroma QP list"))?;
                let mut index = 0;
                while index + 1 < range.chroma_qp_list.len()
                    && cabac.bins.bin(&mut cabac.ctx.offset_index)?
                {
                    index += 1;
                }
                self.offsets = range.chroma_qp_list[index];
            }
        }
        Ok(())
    }

    pub(super) fn scaled(&self, sets: &Resolved<'_>, slice: &Slice, c: usize) -> u8 {
        let s = sets.sequence;
        if c == 0 {
            return (self.value + 6 * (s.luma_bits - 8).cast_signed()).cast_unsigned();
        }
        let offset = 6 * (s.chroma_bits - 8).cast_signed();
        let input = (self.value + slice.chroma_qp[c - 1] + self.offsets[c - 1]).clamp(-offset, 57);
        (chroma_qp(s.layout, input) + offset).cast_unsigned()
    }
}

/// Non-linear chroma mapping of table 8-10.
pub(super) fn chroma_qp(layout: Layout, input: i8) -> i8 {
    if layout != Layout::Yuv420 {
        return input.min(51);
    }
    match input {
        ..=29 => input,
        30..=43 => [29, 30, 31, 32, 33, 33, 34, 34, 35, 35, 36, 36, 37, 37]
            [usize::from((input - 30).cast_unsigned())],
        _ => input - 6,
    }
}

impl Cabac<'_, '_> {
    fn qp_delta(&mut self) -> Result<i16, Error> {
        let mut abs = 0i16;
        while abs < 5 && self.bins.bin(&mut self.ctx.qp[usize::from(abs != 0)])? {
            abs += 1;
        }
        if abs == 5 {
            let mut n = 0;
            while self.bins.bypass()? {
                n += 1;
                if n > 5 {
                    return Err(Error::Value("cu_qp_delta_abs"));
                }
            }
            abs += (1 << n) - 1
                + i16::try_from(self.bins.bits(n)?).map_err(|_| Error::Value("cu_qp_delta_abs"))?;
        }
        Ok(if abs != 0 && self.bins.bypass()? {
            -abs
        } else {
            abs
        })
    }
}
