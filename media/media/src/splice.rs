//! Which packets of a file go into a new MP4 one, and what is shown of them.

mod companions;
mod from_matroska;
mod from_ogg;
mod header;
mod in_fragments;
pub(crate) mod lane;
pub(crate) mod packets;
mod take;

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::iter;
use std::ops::Range;
use std::time::Duration;

use media_isobmff::{Code, Index, Plan as Written, WriteError};
use media_types::{Clock, Edit, Packet, Segments, Span, Track as Timing};

use crate::exact::Exact;
use crate::hevc::{Facts, Headers};
use crate::input::Input;
use crate::{Caveat, Codec, ErrorKind, Hidden, Kind, Mp4, Track};

use self::lane::Lane;
use self::packets::Packets;
use self::take::Take;

pub(crate) use self::companions::Companions;
pub(crate) use self::from_matroska::FromMatroska;
pub(crate) use self::from_ogg::FromOgg;
pub(crate) use self::header::Header;

/// The largest clock that every program reads right.
const LARGEST_CLOCK: u32 = i32::MAX.unsigned_abs();

/// When a cut starts and ends on the source's own timeline. No end means all there is.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cut {
    pub(crate) from: Exact,
    pub(crate) to: Option<Exact>,
}

/// A file needs only the MP4 bytes. Streaming also needs a segment map.
/// Keep the two return types distinct throughout selection and remuxing.
pub(crate) struct Finish<T> {
    /// Write the movie and any additional delivery information.
    write: fn(Index) -> Result<(Written, T), WriteError>,

    /// In DASH the MPD describes playback. Shift both packet clocks by
    /// this many track ticks before writing the unedited fragments.
    manifest_shift: Option<i64>,
}

impl<T> Finish<T> {
    /// Ordinary fragment copies can snap boundaries to a leading video.
    /// DASH already selected and checked one complete AVC or AAC track.
    pub(crate) fn fit_fragments(&self, fragments: Option<Duration>) -> bool {
        fragments.is_some() && self.manifest_shift.is_none()
    }

    fn build(self, index: Index) -> Result<(Written, T), ErrorKind> {
        (self.write)(index).map_err(|why| ErrorKind::refused(None, why))
    }
}

impl Finish<()> {
    pub(crate) const FILE: Self = Self {
        write: |index| Ok((index.finish()?, ())),
        manifest_shift: None,
    };
}

impl Finish<Segments> {
    pub(crate) const HLS: Self = Self {
        write: Index::finish_streaming,
        manifest_shift: None,
    };

    /// Only for a complete, validated DASH representation. Keep all
    /// decoder input, including any priming the MPD removes at playback.
    pub(crate) const fn dash(shift: i64) -> Self {
        Self {
            write: Index::finish_streaming,
            manifest_shift: Some(shift),
        }
    }
}

/// What a new file is made of.
pub(crate) struct Spliced {
    pub(crate) written: Written,

    /// The tracks that are in it, by their index in the source.
    pub(crate) tracks: Vec<u32>,

    /// The cut that was made, if any was asked for. One with fragments can be longer than that.
    pub(crate) cut: Option<Cut>,

    /// When it starts on the source's timeline.
    pub(crate) origin: Exact,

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

    /// Which packets to take of video that goes into fragments.
    pictures: Option<Range<usize>>,
}

/// A track of a file that a new MP4 file is made of.
pub(crate) struct Strand<'a> {
    pub(crate) timing: &'a Timing,

    /// Whether it is meant to be played.
    pub(crate) enabled: bool,

    pub(crate) packets: Packets<'a>,

    /// How long after the start of its first packet it can play from, in its own ticks. For Opus, those should be samples.
    /// If they are longer, this is off by up to half of one.
    pub(crate) unheard: i64,
}

/// A file as the source of a new MP4 one.
pub(crate) struct Splice<'a> {
    /// Its tracks in the terms of every container.
    tracks: &'a [Track],

    /// The same in those of MP4.
    strands: Vec<Strand<'a>>,

    /// When the first starts to play, if that can be counted.
    pub(crate) start: Option<Exact>,

    /// Size of the file.
    size: u64,

    /// How many packets of a track to look at.
    most: usize,

    /// Whether the edits were worked out rather than read, so that no clock may count them all.
    is_made: bool,
}

impl<'a> Splice<'a> {
    pub(crate) fn of_mp4(stored: &'a Mp4, tracks: &'a [Track], size: u64) -> Self {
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
        let strands = stored.tracks.iter().zip(samples);
        let strands = strands.map(|(track, samples)| Strand {
            timing: &track.timing,
            enabled: track.enabled,
            packets: Packets::Listed { samples, hevc: &[] },
            unheard: 0,
        });
        let starts = tracks.iter().filter_map(|track| track.start);
        let start = starts.min_by_key(|start| start.nanoseconds());
        Self {
            tracks,
            strands: strands.collect(),
            start: start.map_or(Some(Exact::ZERO), Exact::of_moment),
            size,
            most: usize::try_from(most).unwrap_or(usize::MAX),
            is_made: false,
        }
    }

    /// Inspect only the tracks used for copying or snapping the cut. The
    /// caller keeps the results alive while lanes borrow the sample tables.
    pub(crate) fn inspect_hevc(
        &mut self,
        stored: &Mp4,
        indices: &[u32],
        input: &mut Input<'_>,
        sampled: &'a mut Vec<Vec<Facts>>,
    ) -> Result<(), ErrorKind> {
        let lead = self
            .tracks
            .iter()
            .position(|track| track.kind == Kind::Video);
        let mut selected = vec![false; self.strands.len()];
        for &index in indices {
            selected[index as usize] = true;
        }
        if let Some(index) = lead {
            selected[index] = true;
        }
        let mut left = crate::survey::MOST;
        sampled.resize_with(self.strands.len(), Vec::new);
        for (index, facts) in sampled.iter_mut().enumerate() {
            let entries = &stored.tracks[index].entries;
            if !selected[index]
                || !entries
                    .iter()
                    .any(|entry| !entry.external && Codec::of_entry(entry) == Codec::H265)
            {
                continue;
            }
            let lane = self.lane(index);
            left = left
                .checked_sub(lane.available)
                .ok_or_else(|| ErrorKind::refused(None, WriteError::TooMany(Code::TRUN)))?;
            Headers::samples(input, &lane, entries, |_, found| {
                facts.push(found);
                true
            })?;
            if let Packets::Listed { hevc, .. } = &mut self.strands[index].packets {
                *hevc = facts;
            }
        }
        Ok(())
    }

    /// A file of `size` bytes whose tracks were given edits that play from zero on.
    pub(crate) const fn of_made(strands: Vec<Strand<'a>>, tracks: &'a [Track], size: u64) -> Self {
        Self {
            tracks,
            strands,
            start: Some(Exact::ZERO),
            size,
            most: usize::MAX,
            is_made: true,
        }
    }

    /// Has nothing play of what comes out of the decoder of the track at `index` first and is not part of the sound. All
    /// else is still on when it was.
    pub(crate) fn leave_out(&mut self, index: usize, skip: Exact) -> Option<()> {
        let strand = &mut self.strands[index];
        strand.unheard = skip.ticks_of(strand.timing.clock)?;

        let placed = self.lane(index).placed()?;
        let mut playing = placed.iter();
        let first = playing.find(|on| !matches!(on.edit, Edit::Empty(_)));
        let others = self.tracks.iter().enumerate();
        let others = others.filter(|&(other, _)| other != index);
        let others = others.filter_map(|(_, track)| Exact::of_moment(track.start?));
        self.start = first
            .map(|on| on.from)
            .into_iter()
            .chain(others)
            .min()
            .or(self.start);
        Some(())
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
        Lane::new(
            &self.strands[index],
            &self.tracks[index],
            self.size,
            self.most,
        )
    }

    /// Moves a time since the start to where a cut can be made.
    pub(crate) fn cut(&self, from: Exact, to: Option<Exact>) -> Result<Cut, ErrorKind> {
        let lead = self.lead();
        let start = self.start.ok_or(ErrorKind::TimeRange)?;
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

    /// The same for a range that was asked for, if any was.
    pub(crate) fn asked(
        &self,
        range: Option<(Duration, Option<Duration>)>,
    ) -> Result<Option<Cut>, ErrorKind> {
        let exact = |time| Exact::of_duration(time).ok_or(ErrorKind::TimeRange);
        let cut = range.map(|(from, to)| self.cut(exact(from)?, to.map(exact).transpose()?));
        cut.transpose()
    }

    /// What a cut takes of the file, counted from its start, if only these tracks are copied. Also whether
    /// that goes on until the last of them ends.
    pub(crate) fn range(
        &self,
        cut: Cut,
        tracks: &[u32],
    ) -> Result<(Range<Duration>, bool), ErrorKind> {
        let start = self.start.ok_or(ErrorKind::TimeRange)?;
        let since = |time: Exact| time.minus(start).map(Exact::duration);
        let since = |time| since(time).ok_or(ErrorKind::TimeRange);
        // Tracks that are not copied may go on for longer.
        let mut end = None;
        for &track in tracks {
            end = end.max(self.end(track)?.map(since).transpose()?);
        }
        let to = cut.to.map(since).transpose()?;
        let to = to.filter(|&to| end.is_none_or(|end| to < end));
        let range = since(cut.from)?..to.or(end).unwrap_or_default();
        Ok((range, to.is_none()))
    }

    /// When a track no longer plays, if that is known.
    fn end(&self, index: u32) -> Result<Option<Exact>, ErrorKind> {
        if self.is_made {
            let plain = self.lane(index as usize).plain()?;
            return Ok(plain.map(|plain| plain.to));
        }
        let track = &self.tracks[index as usize];
        let times = track.start.zip(track.length);
        Ok(times.and_then(|(start, length)| {
            Exact::of_moment(start)?.plus(Exact::of_span(length.span())?)
        }))
    }

    /// Puts the tracks with these indices into a new file. If that is to have fragments, each lasts at least as
    /// long as is said.
    pub(crate) fn run<T>(
        &self,
        indices: &[u32],
        cut: Option<Cut>,
        header: &Header<'_>,
        fragments: Option<Duration>,
        finish: Finish<T>,
    ) -> Result<(Spliced, T), ErrorKind> {
        let mut caveats = Vec::new();
        let fit_fragments = finish.fit_fragments(fragments);
        let (parts, origin, cut) = if fit_fragments {
            self.parts_in_fragments(indices, cut, &mut caveats)?
        } else {
            let parts = indices.iter().map(|&index| self.part(index, cut));
            let origin = cut.map_or(Exact::ZERO, |cut| cut.from);
            (parts.collect::<Result<_, _>>()?, origin, cut)
        };
        let is_whole = cut.is_none() && !fit_fragments;
        let mut takes = self.takes(parts, is_whole, fragments.is_some(), &mut caveats)?;
        if takes.iter().all(|take| take.range.is_empty()) {
            return Err(if cut.is_some() {
                ErrorKind::NothingPlays
            } else {
                ErrorKind::NoFrames
            });
        }
        if !is_whole {
            for take in &mut takes {
                take.fix_end();
                if fragments.is_none() {
                    if take.range.len() > 1 {
                        take.fit_aac(header)?;
                    }
                    take.cover_delay(&mut caveats);
                }
            }
        }

        let refused = |track| move |reason| ErrorKind::refused(track, reason);
        let preface = header.movie();
        let prefaces = takes.iter().map(|take| {
            let track = take.lane.described.index;
            let edits = if finish.manifest_shift.is_some() {
                &[][..]
            } else {
                &take.edits
            };
            let preface = header.track(track, edits);
            preface.map_err(refused(Some(track)))
        });
        let prefaces = prefaces.collect::<Result<_, _>>()?;
        let preface = preface.map_err(refused(None))?;
        let index = match fragments {
            Some(_) => Index::fragmented(preface, prefaces),
            None => Index::new(preface, prefaces),
        };
        let mut index = index.map_err(refused(None))?;
        match fragments {
            Some(at_least) => Self::add_in_fragments(
                &mut index,
                &takes,
                at_least,
                finish.manifest_shift.unwrap_or(0),
            )?,
            None => Self::add_as_stored(&mut index, &takes)?,
        }
        let (written, layout) = finish.build(index)?;

        Self::note_losses(&takes, &written, &mut caveats);
        Ok((
            Spliced {
                written,
                tracks: takes.iter().map(|take| take.lane.described.index).collect(),
                cut,
                origin,
                hidden: takes.iter().filter_map(Take::hidden).collect(),
                caveats,
            },
            layout,
        ))
    }

    /// Adds the packets of all tracks in the order of the source, where sound is next to the pictures it goes with.
    fn add_as_stored(index: &mut Index, takes: &[Take<'_>]) -> Result<(), ErrorKind> {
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
                let refused = |reason| ErrorKind::refused(Some(packet.track), reason);
                index.add(place, &packet).map_err(refused)?;
            }
            nexts.extend(packets.peek().map(|next| Reverse((start(next), place))));
        }
        Ok(())
    }

    /// Works out what to take of each track, given what plays of it: all there is if the file `is_whole`.
    fn takes(
        &self,
        mut parts: Vec<Part<'a>>,
        is_whole: bool,
        in_fragments: bool,
        caveats: &mut Vec<Caveat>,
    ) -> Result<Vec<Take<'a>>, ErrorKind> {
        if !is_whole || self.is_made || parts.iter().any(|part| part.is_short) {
            self.fit_clocks(&mut parts, in_fragments)?;
        }

        // Players that take no notice of edits show everything from the first packet on. For them, all
        // tracks start with what goes with the first picture that is copied.
        let mut ahead = Exact::ZERO;
        if !is_whole && !in_fragments {
            let video = parts.iter().find_map(|part| {
                let is_video = part.lane.described.kind == Kind::Video;
                let edits = part.edits.as_ref().filter(|_| is_video)?;
                part.lane.lead_in(edits)
            });
            ahead = video.unwrap_or(Exact::ZERO);
        }

        let mut takes = Vec::new();
        for part in parts {
            let track = part.lane.described.index;
            caveats.extend(part.is_short.then_some(Caveat::CutShort { track }));
            let take = match (part.edits, part.pictures) {
                (None, _) => None,
                (Some(edits), _) if is_whole => Some(Take::whole(part.lane, edits)),
                (Some(edits), Some(range)) => Take::pictures(part.lane, edits, range),
                (Some(edits), None) if in_fragments => Take::shown(part.lane, edits),
                (Some(edits), None) => Take::part(part.lane, edits, ahead),
            };
            let Some(take) = take else {
                caveats.push(Caveat::LeftOut { track });
                continue;
            };
            if take.keyless {
                caveats.push(Caveat::NoKeyframe { track });
            }
            if !take.lane.enabled {
                caveats.push(Caveat::Disabled { track });
            }
            takes.push(take);
        }
        Ok(takes)
    }

    /// Works out what plays of a track.
    fn part(&self, index: u32, cut: Option<Cut>) -> Result<Part<'a>, ErrorKind> {
        let lane = self.lane(index as usize);
        let mut edits = match cut {
            Some(cut) => lane.clip(cut)?,
            None => Some(lane.timing.edits.clone()),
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
            pictures: None,
        })
    }

    /// Makes sure that one clock can count all edits. If there is none, they are rounded to one that counts
    /// where the cut is made, which is where the lead's ticks are, and microseconds.
    fn fit_clocks(&self, parts: &mut [Part<'_>], in_fragments: bool) -> Result<(), ErrorKind> {
        const MICROSECOND: u32 = 1_000_000;

        let lengths = parts.iter().flat_map(|part| {
            let edits = part.edits.iter().flatten();
            edits.flat_map(|edit| {
                let tick = Exact::new(1, part.lane.clock());
                // With fragments, a track waits for whole ticks of its own, which are added to what follows.
                let waits = in_fragments && matches!(edit, Edit::Empty(_));
                let length = edit.length().map_or(tick, Exact::of_span);
                iter::once(length).chain(waits.then_some(tick))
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
            let lane = &takes[place as usize].lane;
            Caveat::Gaps {
                track: lane.described.index,
                count,
                longest: Span::new(longest, lane.timing.clock),
            }
        }));

        let mut names = BTreeMap::new();
        let in_fragments = takes.iter().flat_map(|take| take.lane.all.other());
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
