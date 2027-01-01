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

    /// How long before the first packet is presented decoding starts.
    pub delay: u64,
}

impl DecodeTimes {
    /// From presentation times in decode order. `None` if a result does not fit.
    ///
    /// Packets that are presented out of order have to be decoded some places ahead. Each takes the time that is
    /// so many places earlier in the order of presentation, with the fewest places that make none late. The
    /// first have no such time, and are as far apart as most are.
    ///
    /// So a pause between two packets does not move those before it.
    #[must_use]
    pub fn from_presentation(pts: &[i64]) -> Option<Self> {
        let mut sorted = pts.to_vec();
        sorted.sort_unstable();
        let place = |time: i64| sorted.partition_point(|&other| other <= time);
        let late = pts.iter().zip(1..);
        let late = late.map(|(&time, nth): (_, usize)| nth.saturating_sub(place(time)));
        let depth = late.max().unwrap_or(0);

        let step = i64::try_from(Self::usual_step(&sorted)).ok()?;
        let first = sorted.first().copied().unwrap_or(0);
        let before = (1..=depth).rev().map(|places| {
            let places = i64::try_from(places).ok()?;
            first.checked_sub(places.checked_mul(step)?)
        });
        let after = sorted.iter().take(sorted.len() - depth).copied().map(Some);
        let times: Vec<_> = before.chain(after).collect::<Option<_>>()?;
        let delay = times.first().map_or(0, |time| first.abs_diff(*time));
        Some(Self { times, delay })
    }

    /// The median of how far apart times in order are, and at least 1.
    fn usual_step(sorted: &[i64]) -> u64 {
        let steps = sorted.windows(2).map(|two| two[1].abs_diff(two[0]));
        let mut steps: Vec<_> = steps.collect();
        if steps.is_empty() {
            return 1;
        }
        let middle = steps.len() / 2;
        let (_, &mut median, _) = steps.select_nth_unstable(middle);
        median.max(1)
    }
}
