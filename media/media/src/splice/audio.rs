//! Audio tracks kept as packets alongside a newly encoded MP4 video track.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::num::NonZeroU32;

use media_isobmff::{Index, Plan, TrackPreface};
use media_types::{Clock, Edit, Packet, Packing, Payload};

use super::in_fragments::Queue;
use super::{Cut, Header, Splice, Take};
use crate::exact::Exact;
use crate::{Caveat, ErrorKind, Hidden, Refusal};

/// Each queue holds at most one pending packet. The video occupies track 0
/// in the index, followed by the copied tracks in input order.
pub(crate) struct Audio<'a> {
    /// Identity of the original video track, distinct from the copied ones.
    pub(crate) video_id: NonZeroU32,

    /// Time the first encoded picture waits for the sound, if any.
    delay: Exact,

    /// Audio track headers, transferred to the index when the video setup is known.
    headers: Vec<TrackPreface>,

    /// What will play of each original track, including its edits.
    takes: Vec<Take<'a>>,

    /// One iterator per input audio track.
    queues: Vec<Queue<Box<dyn Iterator<Item = Packet> + 'a>>>,

    /// Next decode times in nanoseconds, with ties broken in track order.
    next: BinaryHeap<Reverse<(i128, u32)>>,

    /// Changes to timing or metadata to report along with the video.
    pub(crate) caveats: Vec<Caveat>,
}

impl<'a> Splice<'a> {
    /// Apply exactly the edit and preroll rules of an audio-only MP4 copy.
    /// Every requested track must contribute to the new file.
    pub(crate) fn audio(
        &self,
        indices: &[u32],
        cut: Option<Cut>,
        header: &Header<'_>,
        video_id: NonZeroU32,
        delay: Exact,
        mut caveats: Vec<Caveat>,
    ) -> Result<Audio<'a>, ErrorKind> {
        let mut parts = Vec::with_capacity(indices.len());
        for &i in indices {
            let refused = |reason: Refusal| ErrorKind::refused(Some(i), reason);
            for description in &self.tracks[i as usize].setups {
                if description.external {
                    return Err(refused(Refusal::External));
                }
                match description.packing {
                    Packing::Whole => {}
                    Packing::Encrypted => return Err(refused(Refusal::Encrypted)),
                    _ => return Err(refused(Refusal::Packed)),
                }
            }
            let part = self.part(i, cut)?;
            let lane = &part.lane;
            if part.is_short
                || !lane.missing().is_empty()
                || lane.missing_times().next().is_some()
                || !continuous(lane.packets())
            {
                return Err(refused(Refusal::AudioTiming));
            }

            // An edit list can hide even a nonempty sample table.
            if let Some(edits) = &part.edits
                && !edits.is_empty()
                && !lane.played.is_some_and(|(first, last)| {
                    lane.shown_by_each(edits)
                        .any(|r| r.start.max(first) < r.end.min(last))
                })
            {
                return Err(ErrorKind::NoSound);
            }

            // One queue maps one continuous interval to the movie clock.
            if let Some(edits) = part.edits.as_deref()
                && !matches!(
                    edits,
                    [] | [Edit::Play { .. }] | [Edit::Empty(_), Edit::Play { .. }]
                )
            {
                return Err(refused(Refusal::Edits));
            }
            parts.push(part);
        }
        let mut takes = self.takes(parts, cut.is_none(), false, &mut caveats)?;
        if takes.len() != indices.len() || takes.iter().any(|take| take.range.is_empty()) {
            return Err(ErrorKind::NoSound);
        }
        let mut headers = Vec::with_capacity(takes.len());
        for take in &mut takes {
            if cut.is_some() {
                take.fix_end();
                take.fit_aac(header)?;
                take.cover_delay(&mut caveats);
            }
            let track = take.lane.described.index;
            headers.push(
                header
                    .track(track, &take.edits)
                    .map_err(|e| ErrorKind::refused(Some(track), e))?,
            );
        }
        let mut queues: Vec<_> = takes.iter().map(Queue::new).collect();
        let next = queues
            .iter_mut()
            .zip(1..)
            .filter_map(|(queue, place)| Some(Reverse((queue.next_time()?, place))))
            .collect();
        Ok(Audio {
            video_id,
            delay,
            headers,
            takes,
            queues,
            next,
            caveats,
        })
    }
}

/// Check the uncut track. A gap outside the kept packets could otherwise
/// make a cut in the gap look like a continuation of the previous packet.
fn continuous(packets: impl Iterator<Item = Packet>) -> bool {
    let mut next = None;
    for packet in packets {
        let (Some(pts), Some(dts), Some(duration)) = (packet.pts, packet.dts, packet.duration)
        else {
            return false;
        };
        if duration == 0 || next.is_some_and(|times| times != (pts, dts)) {
            return false;
        }
        next = pts
            .checked_add_unsigned(duration)
            .zip(dts.checked_add_unsigned(duration));
        if next.is_none() {
            return false;
        }
    }
    true
}

impl Audio<'_> {
    pub(crate) fn add_headers(&mut self, tracks: &mut Vec<TrackPreface>) {
        tracks.append(&mut self.headers);
    }

    /// Write packets strictly before a video sample, or drain the tail
    /// when the video has ended. Compare actual edited times across clocks.
    pub(crate) fn add_before(
        &mut self,
        index: &mut Index,
        video: Option<(i64, Clock)>,
        mut copy: impl FnMut(&Payload) -> Result<Payload, ErrorKind>,
    ) -> Result<(), ErrorKind> {
        let until = match video {
            Some((at, clock)) => Exact::new(at, clock)
                .and_then(|at| at.plus(self.delay))
                .and_then(|at| at.ticks_of(Clock::NANOSECONDS))
                .map(i128::from)
                .ok_or(ErrorKind::TimeRange)?,
            None => i128::MAX,
        };
        while let Some(&Reverse((time, place))) = self.next.peek() {
            if time >= until {
                break;
            }
            self.next.pop();
            let queue = &mut self.queues[place as usize - 1];
            let mut packet = queue.packets.next().ok_or(ErrorKind::NoSound)?;
            packet.payload = copy(&packet.payload)?;
            index
                .add(place, &packet)
                .map_err(|e| ErrorKind::refused(Some(packet.track), e))?;
            self.next
                .extend(queue.next_time().map(|at| Reverse((at, place))));
        }
        Ok(())
    }

    /// Do not silently close gaps or move samples to make a discontinuous track fit.
    pub(crate) fn report(
        &mut self,
        written: &Plan,
        tracks: &mut Vec<u32>,
        hidden: &mut Vec<Hidden>,
    ) -> Result<(), ErrorKind> {
        if let Some(gap) = written.gaps.first() {
            let index = gap
                .track
                .checked_sub(1)
                .and_then(|i| self.takes.get(i as usize))
                .map(|take| take.lane.described.index);
            return Err(ErrorKind::refused(index, Refusal::AudioTiming));
        }
        Splice::note_losses(&self.takes, written, &mut self.caveats);
        tracks.extend(self.takes.iter().map(|take| take.lane.described.index));
        hidden.extend(self.takes.iter().filter_map(Take::hidden));
        Ok(())
    }
}
