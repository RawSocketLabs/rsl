//! Play local MP4 timed text on the movie clock before applying the requested range.

mod sample;
mod style;

use std::io::{self, Write};
use std::ops::Range;
use std::path::Path;

use media_isobmff::{Movie, Samples, Track};
use media_types::{Clock, Edit, Packet};

use super::{Selected, SubtitleFault as Fault, SubtitleFormat, Totals};
use crate::exact::Exact;
use crate::input::Input;
use crate::note::Notes;
use crate::{Action, Coverage, Error, ErrorKind, Mp4, Note, Refusal};

impl Selected {
    /// Re-read the tables on each pass. The plan keeps neither the sample
    /// index nor a second copy of the subtitles.
    pub(super) fn timed_text(
        &self,
        input: &mut Input<'_>,
        out: &mut impl Write,
        path: &Path,
    ) -> Result<Totals, Error> {
        let reading = |kind| Error::new(Action::Copy, self.from.name(), kind);
        let refused = |at, kind| {
            reading(ErrorKind::refused(
                Some(self.track),
                Refusal::Subtitle { at, kind },
            ))
        };
        let mut notes = Notes::default();
        let (movie, coverage) = Mp4::read(input, &mut notes).map_err(reading)?;
        let track = movie
            .tracks
            .get(self.track as usize)
            .ok_or_else(|| reading(ErrorKind::Changed))?;
        let at = track.atom.at;
        if coverage != Coverage::Whole
            || notes.first_damage().is_some()
            || notes
                .finish()
                .iter()
                .any(|note| matches!(note, Note::CutShort { .. } | Note::Trailing { .. }))
        {
            return Err(refused(at, Fault::Movie));
        }
        let count = movie.clear_sample_count(self.track).map_err(reading)?;
        let mut bytes_left = movie
            .media_bytes()
            .ok_or_else(|| refused(at, Fault::Movie))?;
        if count > bytes_left / 2 {
            return Err(refused(at, Fault::Movie));
        }
        let default = sample::description(track, self.format).map_err(|kind| refused(at, kind))?;
        let mut playback = Playback::new(&movie.movie, track).map_err(|kind| refused(at, kind))?;
        let mut text = String::new();
        let mut totals = Totals::default();
        let mut seen = 0;
        let tables = movie.samples.iter().filter(|part| part.track == self.track);
        for packet in tables.flat_map(Samples::packets) {
            let bytes =
                extent(&movie, &packet, &mut bytes_left).map_err(|kind| refused(at, kind))?;
            let offset = bytes.start;
            let data = input.get(bytes).map_err(|e| reading(e.into()))?;
            let value =
                sample::decode(data, default, self.format).map_err(|kind| refused(offset, kind))?;
            let span = playback
                .advance(&packet, value.is_none())
                .map_err(|kind| refused(offset, kind))?;
            seen += 1;
            if let Some(value) = value {
                text.clear();
                let output = span.and_then(|s| self.window.keep(&s));
                match value {
                    sample::Text::Plain(body) => {
                        totals.plain(self.format, &mut text, output, &body)
                    }
                    sample::Text::WebVtt(body) => {
                        totals.cue(SubtitleFormat::WebVtt, &mut text, output, |s| {
                            s.push_str(&body);
                        })
                    }
                }
                .map_err(|kind| refused(offset, kind))?;
                out.write_all(text.as_bytes())
                    .map_err(|e: io::Error| Error::new(Action::Write, path, e))?;
            }
        }
        if seen != count {
            return Err(refused(at, Fault::Movie));
        }
        Ok(totals)
    }
}

/// Validate a single contiguous sample before fetching it. Bound repeated
/// references to the same bytes by the total size of media data in the file.
fn extent(movie: &Mp4, packet: &Packet, budget: &mut u64) -> Result<Range<u64>, Fault> {
    let mut ranges = packet.payload.ranges();
    let bytes = ranges.next().ok_or(Fault::Sample)?;
    if packet.setup != 0
        || ranges.next().is_some()
        || !movie.contains_media(&bytes)
        || packet.discard.start != 0
        || packet.discard.end != 0
    {
        return Err(Fault::Movie);
    }
    let len = bytes.end - bytes.start;
    if len > sample::MAX_BYTES {
        return Err(Fault::Modifiers);
    }
    *budget = budget.checked_sub(len).ok_or(Fault::Movie)?;
    Ok(bytes)
}

/// A forward edit and an optional leading interval in which nothing plays.
/// Packet times remain on the stored clock until projected here.
struct Playback {
    /// Ticks per second for sample start and duration.
    clock: Clock,

    /// Media time corresponding to the end of the initial wait.
    start: Exact,

    /// Exclusive media end, if the play edit specifies one.
    end: Option<Exact>,

    /// Initial delay minus the source time skipped by the edit.
    shift: Exact,

    /// An advertised movie or track end on the edited clock.
    limit: Option<Exact>,

    /// The previous sample owns the display up to this media tick.
    /// A clear sample also takes effect at its own presentation time.
    until: i128,
}

impl Playback {
    fn new(movie: &Movie, track: &Track) -> Result<Self, Fault> {
        let timing = &track.timing;
        let mut edits = timing.edits.as_slice();
        let mut wait = Exact::ZERO;
        if let [Edit::Empty(span), rest @ ..] = edits {
            wait = Exact::of_span(*span).ok_or(Fault::Time)?;
            edits = rest;
        }
        let (start, end) = match edits {
            [] if timing.edits.is_empty() => (Exact::ZERO, None),
            [Edit::Play { start, length }] if *start >= 0 => {
                let start = Exact::new(*start, timing.clock).ok_or(Fault::Time)?;
                let end = length
                    .map(|span| {
                        Exact::of_span(span)
                            .and_then(|n| start.plus(n))
                            .ok_or(Fault::Time)
                    })
                    .transpose()?;
                (start, end)
            }
            _ => return Err(Fault::Edits),
        };
        // Empty initialization movies often leave these at zero.
        let limit = [
            movie.duration,
            movie.fragment_duration,
            track.presentation_duration,
        ]
        .into_iter()
        .flatten()
        .filter(|&ticks| ticks != 0)
        .min()
        .map(|ticks| Exact::new(ticks, movie.clock).ok_or(Fault::Time))
        .transpose()?;
        Ok(Self {
            clock: timing.clock,
            start,
            end,
            shift: wait.minus(start).ok_or(Fault::Time)?,
            limit,
            until: 0,
        })
    }

    fn advance(&mut self, packet: &Packet, empty: bool) -> Result<Option<Range<u64>>, Fault> {
        let pts = i128::from(packet.pts.ok_or(Fault::Time)?);
        if pts < self.until {
            return Err(Fault::Timeline);
        }
        let duration = packet.duration.ok_or(Fault::Duration)?;
        self.until = pts + i128::from(duration);
        if empty {
            // The common zero-duration terminator also clears the display.
            return Ok(None);
        }
        if duration == 0 {
            return Err(Fault::Duration);
        }
        let start = Exact::new(pts, self.clock)
            .ok_or(Fault::Time)?
            .max(self.start);
        let end = Exact::new(self.until, self.clock).ok_or(Fault::Time)?;
        let end = self.end.map_or(end, |limit| end.min(limit));
        if start >= end {
            return Ok(None);
        }
        let millis = |t: Exact| {
            const MS: Clock = Clock::per_second(1_000);
            let time = t.plus(self.shift).ok_or(Fault::Time)?;
            if self.limit.is_some_and(|end| time > end) {
                return Err(Fault::Timeline);
            }
            let ticks = time.whole_ticks_of(MS).ok_or(Fault::Time)?;
            if Exact::new(ticks, MS) != Some(time) {
                return Err(Fault::Precision);
            }
            u64::try_from(ticks).map_err(|_| Fault::Time)
        };
        Ok(Some(millis(start)?..millis(end)?))
    }
}
