//! Temporal sublayers, decoding order and clock information in parameter sets.

use alloc::vec::Vec;

use crate::Error;
use crate::bits::Bits;

/// Limits on the decoded picture buffer at a given temporal sublayer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Ordering {
    /// Maximum required number of picture buffers, from 1 to 16.
    pub buffering: u8,

    /// Maximum number of pictures decoded before one that precedes them
    /// in output order (`max_num_reorder_pics`).
    pub reorder: u8,

    /// Stored `max_latency_increase_plus1`. Zero leaves latency unbounded.
    pub latency_increase_plus_one: u32,
}

/// Clock of a video or sequence parameter set. One tick lasts
/// `units_in_tick / time_scale` seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Timing {
    /// Number of time units in one clock tick.
    pub units_in_tick: u32,

    /// Time units per second.
    pub time_scale: u32,

    /// Ticks per increment of picture order count, if proportional.
    pub ticks_per_poc: Option<u32>,
}

/// Parts of the hypothetical reference decoder (HRD) syntax that determine
/// how to read later fields. A VPS can reuse them for other layer sets.
#[derive(Default)]
pub(crate) struct Hrd {
    /// Number of schedules, one each for NAL and VCL when present.
    schedules: u8,

    /// Whether each buffer also has sub-picture parameters.
    sub_picture: bool,
}

impl Ordering {
    /// Maximum number of pictures decoded after an output picture that
    /// precede it in output order. Absent when the stream sets no limit.
    #[must_use]
    pub fn max_latency(&self) -> Option<u64> {
        let extra = self.latency_increase_plus_one.checked_sub(1)?;
        Some(u64::from(self.reorder) + u64::from(extra))
    }

    /// The count and the temporal nesting flag use the same syntax in
    /// the video and sequence parameter sets.
    pub(crate) fn sublayers(bits: &mut Bits<'_>) -> Result<(u8, bool), Error> {
        let count = bits.byte(3)? + 1;
        if count > 7 {
            return Err(Error::Value("max_sub_layers_minus1"));
        }
        let nested = bits.flag()?;
        if count == 1 && !nested {
            return Err(Error::Value("temporal_id_nesting_flag"));
        }
        Ok((count, nested))
    }

    /// If only the highest sublayer declares limits, every lower one uses
    /// those same limits (sections 7.4.3.1 and 7.4.3.2.1).
    pub(crate) fn read(bits: &mut Bits<'_>, sublayers: u8) -> Result<Vec<Self>, Error> {
        let all = bits.flag()?;
        let mut limits: Vec<Self> = Vec::with_capacity(usize::from(sublayers));
        for _ in 0..sublayers {
            let slots = bits.limited(15, "max_dec_pic_buffering_minus1")?;
            let reorder = bits.limited(slots, "max_num_reorder_pics")?;
            let next = Self {
                buffering: slots.to_le_bytes()[0] + 1,
                reorder: reorder.to_le_bytes()[0],
                latency_increase_plus_one: bits.ue()?,
            };
            if let Some(prev) = limits.last()
                && (next.buffering < prev.buffering || next.reorder < prev.reorder)
            {
                return Err(Error::Value("sub_layer_ordering_info"));
            }
            if !all {
                limits.resize(usize::from(sublayers), next);
                break;
            }
            limits.push(next);
        }
        Ok(limits)
    }
}

impl Timing {
    pub(crate) fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        let units_in_tick = bits.take(32)?;
        let time_scale = bits.take(32)?;
        if units_in_tick == 0 || time_scale == 0 {
            return Err(Error::Value("timing_info"));
        }
        let ticks_per_poc = if bits.flag()? {
            Some(bits.ue()? + 1)
        } else {
            None
        };
        Ok(Self {
            units_in_tick,
            time_scale,
            ticks_per_poc,
        })
    }
}

impl Hrd {
    /// Consume the schedules of sections E.2.2 and E.2.3. A decoder using
    /// container timestamps does not have to simulate the input buffers.
    pub(crate) fn read(
        &mut self,
        bits: &mut Bits<'_>,
        common: bool,
        sublayers: u8,
    ) -> Result<(), Error> {
        if common {
            self.schedules = bits.byte(1)? + bits.byte(1)?;
            self.sub_picture = self.schedules != 0 && bits.flag()?;
            if self.schedules != 0 {
                if self.sub_picture {
                    bits.skip(8 + 5 + 1 + 5)?;
                }

                // Bit rate and buffer size scales and three delay widths.
                bits.skip(4 + 4 + if self.sub_picture { 4 } else { 0 })?;
                bits.skip(5 + 5 + 5)?;
            }
        }
        for _ in 0..sublayers {
            let fixed = bits.flag()? || bits.flag()?;
            let low_delay = if fixed {
                bits.limited(2047, "elemental_duration_in_tc_minus1")?;
                false
            } else {
                bits.flag()?
            };
            let count = if low_delay {
                1
            } else {
                bits.limited(31, "cpb_cnt_minus1")? + 1
            };
            for _ in 0..self.schedules {
                for _ in 0..count {
                    bits.ue()?;
                    bits.ue()?;
                    if self.sub_picture {
                        bits.ue()?;
                        bits.ue()?;
                    }
                    bits.skip(1)?;
                }
            }
        }
        Ok(())
    }
}
