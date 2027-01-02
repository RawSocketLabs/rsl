//! Tracks kept as packets alongside a newly encoded MP4 video track.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::num::NonZeroU32;

use media_isobmff::{Index, Plan, TrackPreface};
use media_types::{Clock, Edit, Packet, Packing, Payload};

use super::in_fragments::Queue;
use super::{Cut, Header, Splice, Take};
use crate::exact::Exact;
use crate::{Caveat, Codec, ErrorKind, Hidden, Kind, Refusal};

/// Each queue holds at most one pending packet. The video occupies track 0
/// in the index, followed by the copied tracks in input order.
pub(crate) struct Companions<'a> {
    /// Identity of the original video track, distinct from the copied ones.
    pub(crate) video_id: NonZeroU32,

    /// Time the first encoded picture waits for another track, if any.
    delay: Exact,

    /// Copied track headers, transferred to the index when the video setup is known.
    headers: Vec<TrackPreface>,

    /// What will play of each original track, including its edits.
    takes: Vec<Take<'a>>,

    /// One iterator per copied track.
    queues: Vec<Queue<Box<dyn Iterator<Item = Packet> + 'a>>>,

    /// Next decode times in nanoseconds, with ties broken in track order.
    next: BinaryHeap<Reverse<(i128, u32)>>,

    /// Changes to timing or metadata to report along with the video.
    pub(crate) caveats: Vec<Caveat>,
}

impl<'a> Splice<'a> {
    /// Apply the MP4 copy rules, including audio preroll.
    /// Every requested track must contribute to the new file.
    pub(crate) fn companions(
        &self,
        indices: &[u32],
        cut: Option<Cut>,
        header: &Header<'_>,
        video_id: NonZeroU32,
        delay: Exact,
        mut caveats: Vec<Caveat>,
    ) -> Result<Companions<'a>, ErrorKind> {
        let mut parts = Vec::with_capacity(indices.len());
        for &i in indices {
            let refused = |reason: Refusal| ErrorKind::refused(Some(i), reason);
            let track = &self.tracks[i as usize];
            let subtitle = track.kind == Kind::Subtitle;
            for description in &track.setups {
                if subtitle && description.codec != Codec::TimedText {
                    return Err(refused(Refusal::SubtitleCopy));
                }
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
                || !continuous(lane.packets(), subtitle)
            {
                return Err(refused(timing(track.kind)));
            }

            // An edit list can hide even a nonempty sample table.
            if let Some(edits) = &part.edits
                && !edits.is_empty()
                && !lane.played.is_some_and(|(first, last)| {
                    lane.shown_by_each(edits)
                        .any(|r| r.start.max(first) < r.end.min(last))
                })
            {
                return Err(empty(track.kind));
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
        let mut kept = takes.iter().peekable();
        for &index in indices {
            let take = kept.next_if(|take| take.lane.described.index == index);
            if take.is_none_or(|take| take.range.is_empty()) {
                return Err(empty(self.tracks[index as usize].kind));
            }
        }
        let mut headers = Vec::with_capacity(takes.len());
        for take in &mut takes {
            if cut.is_some() {
                take.fix_end();
                if take.lane.described.kind == Kind::Audio {
                    take.fit_aac(header)?;
                    take.cover_delay(&mut caveats);
                } else {
                    take.clip_subtitle_end()?;
                }
            }
            let track = take.lane.described.index;
            if take.lane.described.kind == Kind::Subtitle
                && let Header::Copied { stored, .. } = header
                && take.packets().any(|packet| {
                    packet
                        .payload
                        .ranges()
                        .any(|range| !stored.contains_media(&range))
                })
            {
                return Err(ErrorKind::refused(Some(track), Refusal::SubtitleTiming));
            }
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
        Ok(Companions {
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
fn continuous(packets: impl Iterator<Item = Packet>, subtitle: bool) -> bool {
    let mut next = None;
    for packet in packets {
        let (Some(pts), Some(dts), Some(duration)) = (packet.pts, packet.dts, packet.duration)
        else {
            return false;
        };
        if (duration == 0 && !subtitle)
            || (subtitle && pts != dts)
            || next.is_some_and(|times| times != (pts, dts))
        {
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

/// Report an empty requested track using its own kind.
fn empty(kind: Kind) -> ErrorKind {
    if kind == Kind::Audio {
        ErrorKind::NoSound
    } else {
        ErrorKind::NoTrackOf(kind)
    }
}

/// Report timing that the destination cannot preserve.
fn timing(kind: Kind) -> Refusal {
    if kind == Kind::Audio {
        Refusal::AudioTiming
    } else {
        Refusal::SubtitleTiming
    }
}

impl Companions<'_> {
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
            let mut packet = queue.packets.next().ok_or(ErrorKind::Changed)?;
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
            let track = gap
                .track
                .checked_sub(1)
                .and_then(|i| self.takes.get(i as usize))
                .map(|take| take.lane.described);
            return Err(ErrorKind::refused(
                track.map(|track| track.index),
                track.map_or(Refusal::VideoTiming, |track| timing(track.kind)),
            ));
        }
        Splice::note_losses(&self.takes, written, &mut self.caveats);
        tracks.extend(self.takes.iter().map(|take| take.lane.described.index));
        hidden.extend(self.takes.iter().filter_map(Take::hidden));
        Ok(())
    }
}
