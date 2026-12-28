//! Which packets of an MP4 file go into a new one, and what is shown of them.

pub(crate) mod lane;
mod take;

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

use media_isobmff::{Index, Plan as Written, Preface, Samples, TrackPreface};
use media_types::{Clock, Edit, Packet, Span};

use crate::exact::Exact;
use crate::{Caveat, ErrorKind, Hidden, Kind, Mp4, Track};

use self::lane::Lane;
use self::take::Take;

/// The largest clock that every program reads right.
const LARGEST_CLOCK: u32 = i32::MAX.unsigned_abs();

/// When a cut starts and ends on the source's own timeline. No end means all there is.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cut {
    pub(crate) from: Exact,
    pub(crate) to: Option<Exact>,
}

/// What a new file is made of.
pub(crate) struct Spliced {
    pub(crate) written: Written,

    /// The tracks that are in it, by their index in the source.
    pub(crate) tracks: Vec<u32>,

    pub(crate) hidden: Vec<Hidden>,
    pub(crate) caveats: Vec<Caveat>,
}

/// What plays of one track.
struct Part<'a> {
    lane: Lane<'a>,

    /// `None` if nothing does.
    edits: Option<Vec<Edit>>,

    /// Whether it needs packets that are missing in the source.
    is_short: bool,
}

/// An MP4 file as the source of a new one.
pub(crate) struct Splice<'a> {
    stored: &'a Mp4,

    /// The same tracks in the terms of every container.
    tracks: &'a [Track],

    /// What gives the packets of each.
    samples: Vec<Vec<&'a Samples>>,

    /// Size of the file.
    size: u64,

    /// How many packets of a track to look at.
    most: usize,
}

impl<'a> Splice<'a> {
    pub(crate) fn new(stored: &'a Mp4, tracks: &'a [Track], size: u64) -> Self {
        let samples = stored.samples_by_track();
        // Every packet takes at least a byte. A damaged file can claim billions of them in a few bytes, for
        // each of its tracks. They then share what there can be.
        let counts = samples.iter().flatten();
        let counts = counts.map(|samples| samples.sample_count());
        let claimed = counts.fold(0, u64::saturating_add);
        let most = if claimed > size {
            size.div_ceil(samples.len() as u64)
        } else {
            size
        };
        Self {
            stored,
            tracks,
            samples,
            size,
            most: usize::try_from(most).unwrap_or(usize::MAX),
        }
    }

    /// The track whose clock and pictures say where a cut is made. It is the same whichever tracks are
    /// kept, so that they can be cut apart and still fit together.
    fn lead(&self) -> Lane<'a> {
        let video = self
            .tracks
            .iter()
            .position(|track| track.kind == Kind::Video);
        self.lane(video.unwrap_or(0))
    }

    pub(crate) fn lane(&self, index: usize) -> Lane<'a> {
        let samples = self.samples[index].clone();
        Lane::new(
            &self.stored.tracks[index],
            &self.tracks[index],
            samples,
            self.size,
            self.most,
        )
    }

    /// When the first track starts to play.
    pub(crate) fn start(&self) -> Option<Exact> {
        let starts = self.tracks.iter().filter_map(|track| track.start);
        let start = starts.min_by_key(|start| start.nanoseconds());
        start.map_or(Some(Exact::ZERO), Exact::of_moment)
    }

    /// Moves a time since then to where a cut can be made.
    pub(crate) fn cut(&self, from: Exact, to: Option<Exact>) -> Result<Cut, ErrorKind> {
        let lead = self.lead();
        let start = self.start().ok_or(ErrorKind::TimeRange)?;
        let point = |time: Exact| {
            // The start needs no moving, even if the next picture is close.
            let point = if time == Exact::ZERO {
                Some(start)
            } else {
                start.plus(time).and_then(|time| lead.point(time))
            };
            point.ok_or(ErrorKind::TimeRange)
        };
        Ok(Cut {
            from: point(from)?,
            to: to.map(point).transpose()?,
        })
    }

    /// Puts the tracks with these indices into a new file. `moov` is that of this one.
    pub(crate) fn run(
        &self,
        indices: &[u32],
        cut: Option<Cut>,
        moov: &[u8],
    ) -> Result<Spliced, ErrorKind> {
        let mut caveats = Vec::new();
        let mut takes = self.takes(indices, cut, &mut caveats)?;
        if cut.is_some() {
            takes.iter_mut().for_each(Take::fix_end);
        }

        let refused = |track| move |reason| ErrorKind::refused(track, reason);
        let movie = &self.stored.movie;
        let preface = Preface::copied(self.stored.file_type.as_ref(), movie, moov);
        let prefaces = takes.iter().map(|take| {
            let mut track = take.lane.track.clone();
            track.timing.edits.clone_from(&take.edits);
            TrackPreface::copied(&track, movie, moov).map_err(refused(Some(track.index)))
        });
        let prefaces = prefaces.collect::<Result<_, _>>()?;
        let mut index =
            Index::new(preface.map_err(refused(None))?, prefaces).map_err(refused(None))?;

        // In the order of the source, where sound is next to the pictures it goes with.
        let packets = takes.iter().map(|take| take.packets().peekable());
        let mut packets: Vec<_> = packets.collect();
        let start = |packet: &Packet| packet.payload.ranges().next().map(|range| range.start);
        let nexts = packets.iter_mut().zip(0..);
        let nexts =
            nexts.filter_map(|(packets, place)| Some(Reverse((start(packets.peek()?), place))));
        let mut nexts: BinaryHeap<Reverse<(_, u32)>> = nexts.collect();
        while let Some(Reverse((_, place))) = nexts.pop() {
            let packets = &mut packets[place as usize];
            if let Some(packet) = packets.next() {
                let track = Some(packet.track);
                index.add(place, &packet).map_err(refused(track))?;
            }
            nexts.extend(packets.peek().map(|next| Reverse((start(next), place))));
        }
        let written = index.finish().map_err(refused(None))?;

        Self::note_losses(&takes, &written, &mut caveats);
        Ok(Spliced {
            written,
            tracks: takes.iter().map(|take| take.lane.track.index).collect(),
            hidden: takes.iter().filter_map(Take::hidden).collect(),
            caveats,
        })
    }

    /// Works out what to take of each track. At least one has something.
    fn takes(
        &self,
        indices: &[u32],
        cut: Option<Cut>,
        caveats: &mut Vec<Caveat>,
    ) -> Result<Vec<Take<'a>>, ErrorKind> {
        let parts = indices.iter().map(|&index| self.part(index, cut));
        let mut parts = parts.collect::<Result<Vec<_>, _>>()?;
        if cut.is_some() || parts.iter().any(|part| part.is_short) {
            self.fit_clocks(&mut parts)?;
        }

        // Players that take no notice of edits show everything from the first packet on. For them, all
        // tracks start with what goes with the first picture that is copied.
        let mut ahead = Exact::ZERO;
        if cut.is_some() {
            let video = parts.iter().find_map(|part| {
                let is_video = part.lane.described.kind == Kind::Video;
                let edits = part.edits.as_ref().filter(|_| is_video)?;
                part.lane.lead_in(edits)
            });
            ahead = video.unwrap_or(Exact::ZERO);
        }

        let mut takes = Vec::new();
        for part in parts {
            let track = part.lane.track.index;
            caveats.extend(part.is_short.then_some(Caveat::CutShort { track }));
            let take = match (part.edits, cut) {
                (None, _) => None,
                (Some(edits), None) => Some(Take::whole(part.lane, edits)),
                (Some(edits), Some(_)) => Take::part(part.lane, edits, ahead),
            };
            let Some(take) = take else {
                caveats.push(Caveat::LeftOut { track });
                continue;
            };
            if take.keyless {
                caveats.push(Caveat::NoKeyframe { track });
            }
            if !take.lane.track.enabled {
                caveats.push(Caveat::Disabled { track });
            }
            takes.push(take);
        }
        if takes.iter().all(|take| take.range.is_empty()) {
            return Err(if cut.is_some() {
                ErrorKind::NothingPlays
            } else {
                ErrorKind::NoFrames
            });
        }
        Ok(takes)
    }

    /// Works out what plays of a track.
    fn part(&self, index: u32, cut: Option<Cut>) -> Result<Part<'a>, ErrorKind> {
        let lane = self.lane(index as usize);
        let mut edits = match cut {
            Some(cut) => lane.clip(cut)?,
            None => Some(lane.track.timing.edits.clone()),
        };
        let mut is_short = false;
        if let Some(some) = &mut edits {
            let had_any = !some.is_empty();
            is_short = lane.blank_missing(some).ok_or(ErrorKind::TimeRange)?;
            let is_nothing = had_any && some.is_empty();
            edits = edits.filter(|_| !is_nothing);
        }
        Ok(Part {
            lane,
            edits,
            is_short,
        })
    }

    /// Makes sure that one clock can count all edits. If there is none, they are rounded to one that counts
    /// where the cut is made, which is where the lead's ticks are, and microseconds.
    fn fit_clocks(&self, parts: &mut [Part<'_>]) -> Result<(), ErrorKind> {
        const MICROSECOND: u32 = 1_000_000;

        let lengths = parts.iter().flat_map(|part| {
            let edits = part.edits.iter().flatten();
            edits.map(|edit| match edit.length() {
                Some(length) => Exact::of_span(length),
                None => Exact::new(1, part.lane.clock()),
            })
        });
        let mut lengths = lengths.map(|length| length.ok_or(ErrorKind::TimeRange));
        let common = lengths.try_fold(Some(1), |clock, length| {
            let length = length?;
            let common = clock.and_then(|clock| length.common_clock(clock));
            Ok::<_, ErrorKind>(common.filter(|&clock| clock <= LARGEST_CLOCK.into()))
        })?;
        if common.is_some() {
            return Ok(());
        }
        let lead = self.lead().clock().ticks_per_second();
        let finer = lead.checked_mul(MICROSECOND.div_ceil(lead));
        let rate = finer.filter(|&rate| rate <= LARGEST_CLOCK);
        let rate = rate.unwrap_or(if lead <= LARGEST_CLOCK {
            lead
        } else {
            MICROSECOND
        });
        for part in parts {
            // No edits at all would mean that everything plays.
            let Some(edits) = part.edits.take_if(|edits| !edits.is_empty()) else {
                continue;
            };
            let rounded = part.lane.rounded(&edits, Clock::per_second(rate));
            let rounded = rounded.ok_or(ErrorKind::TimeRange)?;
            part.edits = Some(rounded).filter(|edits| !edits.is_empty());
        }
        Ok(())
    }

    /// Notes what is not in the new file besides frames.
    fn note_losses(takes: &[Take<'_>], written: &Written, caveats: &mut Vec<Caveat>) {
        let mut gaps = BTreeMap::new();
        for gap in &written.gaps {
            let (count, longest) = gaps.entry(gap.track).or_insert((0, 0));
            *count += 1;
            *longest = gap.ticks.unsigned_abs().max(*longest);
        }
        caveats.extend(gaps.into_iter().map(|(place, (count, longest))| {
            let track = takes[place as usize].lane.track;
            Caveat::Gaps {
                track: track.index,
                count,
                longest: Span::new(longest, track.timing.clock),
            }
        }));

        let mut names = BTreeMap::new();
        let in_fragments = takes.iter().flat_map(|take| take.lane.samples.iter());
        let in_fragments = in_fragments.flat_map(|samples| &samples.other);
        for atom in in_fragments.chain(&written.left_out) {
            *names.entry(atom.code.to_string()).or_insert(0) += 1;
        }
        caveats.extend(
            names
                .into_iter()
                .map(|(name, count)| Caveat::NotCopied { name, count }),
        );
    }
}
