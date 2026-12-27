//! Times a container did not store exactly, worked out from the ones it did.

use alloc::vec::Vec;

use crate::{Clock, Track};

/// Evenly spaced frame times, used to undo a container's rounding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grid {
    /// Clock the frame duration is exact in.
    pub clock: Clock,

    /// Ticks from one frame to the next.
    pub frame: u32,
}

impl Grid {
    /// Frames `frame` ticks of `clock` apart.
    #[must_use]
    pub const fn new(clock: Clock, frame: u32) -> Self {
        Self { clock, frame }
    }

    /// Moves each time in `pts` to its grid point, in grid ticks after `origin`, where `origin`
    /// is the stored time of a frame known to be on the grid.
    ///
    /// `None` when the grid is not a safe reading of the times:
    /// - a time is more than one [`Track::grain`] off it. Real files are that far out: ffmpeg
    ///   rounds an Opus time after taking off the codec delay, then again adding it back;
    /// - a frame is so short that any time would pass: two grains or less, or three when the track
    ///   declares no frame duration to confirm it;
    /// - the track declares a frame duration that is not this grid's.
    ///
    /// Close rates such as 24 and 24000/1001 cannot be told apart in a short clip that declares
    /// no frame duration. A caller trying several grids must treat two matches as no answer.
    #[must_use]
    pub fn snap(self, track: &Track, origin: i64, pts: &[i64]) -> Option<Vec<i64>> {
        // Everything below is scaled by both clocks' rates, so nothing is rounded.
        let rate = i128::from(self.clock.ticks_per_second());
        let step = i128::from(self.frame) * i128::from(track.clock.ticks_per_second());
        let grain = i128::from(track.grain) * rate;
        let declared = track.frame.map(|frame| i128::from(frame) * rate);
        let other_rate = declared.is_some_and(|frame| (frame - step).abs() > rate);
        let too_short = if declared.is_some() { 2 } else { 3 } * grain;
        if other_rate || step <= too_short {
            return None;
        }
        pts.iter()
            .map(|&time| {
                let exact = (i128::from(time) - i128::from(origin)) * rate;
                let index = (exact + step / 2).div_euclid(step);
                let on_grid = (exact - index * step).abs() <= grain;
                on_grid.then(|| i64::try_from(index * i128::from(self.frame)).ok())?
            })
            .collect()
    }
}

/// Decode times worked out for a track that stores only presentation times, as Matroska does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodeTimes {
    /// One time per packet, in decode order.
    pub times: Vec<i64>,

    /// How far decoding runs ahead of presentation: the least that makes no packet late.
    pub delay: u64,
}

impl DecodeTimes {
    /// From presentation times in decode order. `None` if a result does not fit.
    ///
    /// The nth packet to decode takes the nth earliest presentation time, less the delay.
    #[must_use]
    pub fn from_presentation(pts: &[i64]) -> Option<Self> {
        let mut sorted = pts.to_vec();
        sorted.sort_unstable();
        let late = |(&slot, &pts): (&i64, &i64)| (slot > pts).then(|| slot.abs_diff(pts));
        let delay = sorted.iter().zip(pts).filter_map(late).max().unwrap_or(0);
        let times = sorted
            .iter()
            .map(|slot| slot.checked_sub_unsigned(delay))
            .collect::<Option<_>>()?;
        Some(Self { times, delay })
    }
}
