//! When pictures are shown (picture order counts, section 8.2.1).

use core::ops::Shr;

use crate::{Error, Order, Place, SequenceSet, Slice, Structure};

/// When a picture is shown, next to others since the last one that made the decoder forget all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Moment {
    /// That of the top field (`TopFieldOrderCnt`).
    pub(crate) top: i32,

    /// That of the bottom field (`BottomFieldOrderCnt`).
    pub(crate) bottom: i32,
}

/// What the picture before says about when the next one is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Clock {
    /// Where the last picture was that others need, all but the lowest bits (`prevPicOrderCntMsb`).
    high: i64,

    /// The lowest bits of that (`prevPicOrderCntLsb`).
    low: i64,

    /// The number of the last frame (`prevFrameNum`).
    frame_num: u16,

    /// What to add to it for all the times that it started over (`prevFrameNumOffset`).
    offset: i64,
}

/// What a frame says about when it is shown.
#[derive(Clone, Copy)]
struct Stored {
    frame_num: u16,
    is_idr: bool,

    /// Whether others need it.
    is_needed: bool,

    /// Nothing if the frame is missing.
    place: Option<Place>,
}

impl Moment {
    /// That of a frame, which is the earlier one of its fields, or of one field (`PicOrderCnt`).
    pub(crate) fn of(self, structure: Structure) -> i32 {
        match structure {
            Structure::Frame => self.top.min(self.bottom),
            Structure::TopField => self.top,
            Structure::BottomField => self.bottom,
        }
    }
}

impl Clock {
    /// When the picture of a slice is shown, and what to go on with after it.
    pub(crate) fn moment(&self, slice: &Slice) -> Result<(Moment, Self), Error> {
        self.next(
            &slice.sequence,
            Stored {
                frame_num: slice.frame_num,
                is_idr: slice.idr.is_some(),
                is_needed: slice.importance > 0,
                place: Some(slice.place),
            },
        )
    }

    /// The same for a frame that is missing.
    pub(crate) fn missing(
        &self,
        set: &SequenceSet,
        frame_num: u16,
    ) -> Result<(Moment, Self), Error> {
        self.next(
            set,
            Stored {
                frame_num,
                is_idr: false,
                is_needed: true,
                place: None,
            },
        )
    }

    fn next(&self, set: &SequenceSet, frame: Stored) -> Result<(Moment, Self), Error> {
        let start = if frame.is_idr { Self::default() } else { *self };
        let mut next = start.count(set, frame.frame_num);
        let (top, bottom) = match &set.order {
            Order::Stored { bits } => {
                // Nothing says when a missing frame would be shown.
                let Some(Place::Stored { low, bottom }) = frame.place else {
                    return Ok((Moment::default(), next));
                };
                let top = start.widened(low, *bits);
                if frame.is_needed {
                    next.low = low.into();
                    next.high = top - next.low;
                }
                (top, top + i64::from(bottom))
            }
            Order::Expected {
                for_unneeded,
                for_bottom,
                cycle,
                ..
            } => {
                let changes = match frame.place {
                    Some(Place::Expected { changes }) => changes.map(i64::from),
                    _ => [0; 2],
                };
                let mut count = if cycle.is_empty() {
                    0
                } else {
                    next.offset + i64::from(frame.frame_num)
                };
                if !frame.is_needed && count > 0 {
                    count -= 1;
                }
                let expected = expected(cycle, count);
                let more = if frame.is_needed { 0 } else { *for_unneeded };
                let top = expected + i64::from(more) + changes[0];
                (top, top + i64::from(*for_bottom) + changes[1])
            }
            Order::AsStored => {
                let twice = 2 * (next.offset + i64::from(frame.frame_num));
                let moment = twice - i64::from(!frame.is_needed);
                (moment, moment)
            }
        };
        let narrow = |value: i64| i32::try_from(value).map_err(|_| Error::Value("picture order"));
        let moment = Moment {
            top: narrow(top)?,
            bottom: narrow(bottom)?,
        };
        Ok((moment, next))
    }

    /// Goes on to the next frame. Counts how often the numbers of frames have started over.
    fn count(self, set: &SequenceSet, frame_num: u16) -> Self {
        let more = if self.frame_num > frame_num {
            1 << set.frame_num_bits
        } else {
            0
        };
        Self {
            frame_num,
            offset: self.offset + more,
            ..self
        }
    }

    /// Adds the higher bits to the lowest `bits` of a place: those with which it is nearest to the last picture that
    /// others need (section 8.2.1.1).
    fn widened(self, low: u16, bits: u8) -> i64 {
        let low = i64::from(low);
        let all = 1 << bits;
        let half = all / 2;
        if low < self.low && self.low - low >= half {
            self.high + all + low
        } else if low > self.low && low - self.low > half {
            self.high - all + low
        } else {
            self.high + low
        }
    }

    /// What to go on with after a picture that made the decoder forget all, itself shown at `moment`. Gives when that
    /// is once it counts as the first one.
    pub(crate) fn restarted(moment: Moment, structure: Structure) -> (Moment, Self) {
        let start = moment.of(structure);
        // They can be further apart than a number can say, but then the stream is broken anyway.
        let moment = Moment {
            top: moment.top.saturating_sub(start),
            bottom: moment.bottom.saturating_sub(start),
        };
        let low = match structure {
            Structure::BottomField => 0,
            _ => moment.top.into(),
        };
        let clock = Self {
            low,
            ..Self::default()
        };
        (moment, clock)
    }
}

/// How far it is from the picture `first` to the one that is shown at `now`, next to how far it is to `second`, in parts
/// of 256 (`DistScaleFactor` in section 8.4.1.2.3). Nothing if the two are at the same place.
pub(crate) fn part(now: i32, first: i32, second: i32) -> Option<i32> {
    let apart = |to: i32| to.saturating_sub(first).clamp(-128, 127);
    let all = apart(second);
    let inverse = (16_384 + (all / 2).abs()).checked_div(all)?;
    let part = (apart(now) * inverse + 32).shr(6_u32);
    Some(part.clamp(-1024, 1023))
}

/// Where the frame is that is number `count` of those that others need, if each comes as much later than the one before
/// as `cycle` says in turn. The first one has the number 1.
fn expected(cycle: &[i32], count: i64) -> i64 {
    let Ok(before) = usize::try_from(count - 1) else {
        return 0;
    };
    let sum = |steps: &[i32]| steps.iter().copied().map(i64::from).sum::<i64>();
    let (cycles, rest) = (before / cycle.len(), before % cycle.len());
    i64::try_from(cycles)
        .unwrap_or(i64::MAX)
        .saturating_mul(sum(cycle))
        + sum(&cycle[..=rest])
}

#[cfg(test)]
mod tests {
    use super::{expected, part};

    #[test]
    fn a_part_is_what_lies_between_two_pictures() {
        assert_eq!(part(4, 0, 8), Some(128));
        assert_eq!(part(2, 0, 6), Some(85));
        assert_eq!(part(6, 0, 2), Some(768));
        // The first one is shown later.
        assert_eq!(part(2, 4, 6), Some(-256));
        assert_eq!(part(0, 8, 4), Some(512));
        assert_eq!(part(1, 3, 3), None);
        // Neither can be further away than that, nor the result larger.
        assert_eq!(part(1000, 0, 2000), Some(256));
        assert_eq!(part(i32::MAX, i32::MIN, 0), Some(256));
        assert_eq!(part(100, 0, 1), Some(1023));
        assert_eq!(part(-100, 0, 1), Some(-1024));
    }

    #[test]
    fn frames_follow_the_cycle() {
        let cycle = [2, 4, 6];
        let places = [0, 1, 2, 3, 4, 5, 6, 7].map(|count| expected(&cycle, count));
        assert_eq!(places, [0, 2, 6, 12, 14, 18, 24, 26]);
        assert_eq!(expected(&[], 0), 0);
    }
}
