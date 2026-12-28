//! Where the frames of a FLAC file belong in time, by what their headers say.

use std::ops::Range;
use std::time::Duration;

use media_flac::{FrameHeader, Number, StreamInfo};
use media_types::Clock;
use media_wav::WriteError as WavError;

use crate::exact::Exact;
use crate::{ErrorKind, Refusal};

/// Says for each frame what goes into the new file, given the headers of all that can be decoded, in order.
///
/// Zero is where the first of them starts. For what is missing between two there is silence, so that everything after
/// it stays where it was.
#[derive(Clone, Debug)]
pub(crate) struct Timeline {
    info: StreamInfo,

    /// What to take, from when until when. `None` is for all, and for no end.
    asked: Option<(Duration, Option<Duration>)>,

    /// The frame before.
    last: Option<Last>,

    /// Whether numbers that do not say so count samples, once two of them tell.
    is_unmarked: Option<bool>,

    /// The run of frames that the last one is in.
    run: Option<Run>,

    /// How many samples came before the first frame, by its number. `None` if that does not tell.
    pub(crate) first: Option<u64>,

    /// How many samples there were in all since then, with those that are missing.
    passed: u64,

    /// How many samples of the new file are sound, and how many are silence.
    pub(crate) sound: u64,
    pub(crate) silence: u64,

    /// How many samples are missing between frames, taken or not.
    pub(crate) missing: u64,
}

/// What the next frame is compared with.
#[derive(Clone, Copy, Debug)]
struct Last {
    number: Number,
    samples: u16,

    /// How many samples each frame had until now, if all had as many.
    size: Option<u16>,
}

/// What the samples of a run of frames are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Format {
    pub(crate) rate: u32,
    pub(crate) channels: u8,
    pub(crate) bits: u8,
}

/// Frames of one format, one after another.
#[derive(Clone, Debug)]
struct Run {
    format: Format,
    start: Exact,

    /// How many samples it has until now.
    len: u64,

    /// Which of its samples are taken. It can go on after them, or end before.
    taken: Range<u64>,
}

/// What comes next in the new file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Piece {
    /// How many samples of silence.
    pub(crate) silence: u64,

    /// Which samples of the frame follow it.
    pub(crate) taken: Range<usize>,
}

impl Timeline {
    pub(crate) const fn new(info: StreamInfo, asked: Option<(Duration, Option<Duration>)>) -> Self {
        Self {
            info,
            asked,
            last: None,
            is_unmarked: None,
            run: None,
            first: None,
            passed: 0,
            sound: 0,
            silence: 0,
            missing: 0,
        }
    }

    /// Whether nothing that follows can be in the new file.
    pub(crate) fn is_done(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|run| run.len >= run.taken.end)
    }

    /// What the frame with this header, and what is missing before it, add to the new file.
    pub(crate) fn place(&mut self, header: &FrameHeader) -> Result<Piece, ErrorKind> {
        let mut piece = Piece::default();
        let missing = self.missing(header)?;
        if missing > 0 {
            self.missing += missing;
            let taken = self.advance(missing);
            piece.silence = taken.end - taken.start;
            self.silence += piece.silence;
            if self.is_done() {
                return Ok(piece);
            }
        }
        self.fit(Format::of(header))?;
        let taken = self.advance(header.samples.into());
        self.sound += taken.end - taken.start;
        let index = |at: u64| usize::try_from(at).expect("a frame is short");
        piece.taken = index(taken.start)..index(taken.end);
        Ok(piece)
    }

    /// How many samples are missing before this frame.
    fn missing(&mut self, header: &FrameHeader) -> Result<u64, ErrorKind> {
        let (number, samples) = (self.number(header), header.samples);
        let Some(last) = self.last else {
            self.first = number.position(&self.info);
            let size = Some(samples);
            self.last = Some(Last {
                number,
                samples,
                size,
            });
            return Ok(0);
        };
        let missing = match (last.number, number) {
            (Number::Sample(before), Number::Sample(at)) => {
                at.checked_sub(before + u64::from(last.samples))
            }
            (Number::Frame(before), Number::Frame(at)) => at.checked_sub(before + 1).map(u64::from),
            _ => None,
        };
        let missing = missing.ok_or_else(|| ErrorKind::refused(None, Refusal::OutOfOrder))?;
        self.last = Some(Last {
            number,
            samples,
            size: last.size.filter(|&size| size == samples),
        });
        if missing == 0 || matches!(number, Number::Sample(_)) {
            return Ok(missing);
        }
        let declared = self.info.max_block;
        let declared = (self.info.min_block == declared).then_some(declared);
        let size = last.size.or(declared).ok_or_else(|| {
            let at = self.now().map_or(Duration::MAX, Exact::duration);
            ErrorKind::refused(None, Refusal::UnknownGap { at })
        })?;
        Ok(missing * u64::from(size))
    }

    /// The number of this frame, as what it counts.
    ///
    /// Until 2007 there was no mark for numbers that count samples. Files of frames of various sizes had them all the
    /// same (RFC 9639, B.1). From one to the next, they grow by the size of a frame or more. Numbers of frames only do
    /// so if as many frames are missing, and that right after the first.
    fn number(&mut self, header: &FrameHeader) -> Number {
        let Number::Frame(at) = header.number else {
            return header.number;
        };
        let is_fixed = self.info.min_block == self.info.max_block;
        if let Some(last) = &mut self.last
            && let Number::Frame(before) = last.number
            && !is_fixed
            && self.is_unmarked.is_none()
        {
            let is_unmarked = at.saturating_sub(before) >= last.samples.into();
            self.is_unmarked = Some(is_unmarked);
            if is_unmarked {
                last.number = Number::Sample(before.into());
                self.first = Some(before.into());
            }
        }
        if self.is_unmarked == Some(true) {
            Number::Sample(at.into())
        } else {
            header.number
        }
    }

    /// Goes on with a run of this format: the one there is, or a new one if none of it was taken.
    fn fit(&mut self, format: Format) -> Result<(), ErrorKind> {
        if self.run.as_ref().is_some_and(|run| run.format == format) {
            return Ok(());
        }
        let start = self.now().ok_or(ErrorKind::TimeRange)?;
        if self.taken() > 0 {
            let at = start.duration();
            return Err(ErrorKind::refused(None, Refusal::Changes { at }));
        }
        if format.rate == 0 {
            return Err(ErrorKind::refused(None, WavError::Format("rate")));
        }
        self.run = Some(Run {
            format,
            start,
            len: 0,
            taken: format.samples_of(self.asked, start),
        });
        Ok(())
    }

    /// Passes this many samples of the run, and says which of them are taken.
    fn advance(&mut self, samples: u64) -> Range<u64> {
        self.passed += samples;
        self.run.as_mut().map_or(0..0, |run| run.advance(samples))
    }

    /// When the next sample plays, or `None` if that can't be counted.
    fn now(&self) -> Option<Exact> {
        let Some(run) = &self.run else {
            return Some(Exact::ZERO);
        };
        run.time_of(run.len)
    }

    /// How many samples of the new file there are until now.
    pub(crate) const fn taken(&self) -> u64 {
        self.sound + self.silence
    }

    /// What the samples that were taken are.
    pub(crate) fn format(&self) -> Option<Format> {
        self.run.as_ref().map(|run| run.format)
    }

    /// From when until when what was taken plays.
    pub(crate) fn range(&self) -> Option<Range<Duration>> {
        let run = self.run.as_ref()?;
        let end = run.taken.end.min(run.len);
        let start = run.time_of(end.checked_sub(self.taken())?)?;
        Some(start.duration()..run.time_of(end)?.duration())
    }

    /// Whether more was missing than there was, until where it got to.
    pub(crate) const fn is_mostly_missing(&self) -> bool {
        self.missing > self.passed - self.missing
    }

    /// Whether the last sample that was taken is where the file says that the sound ends.
    pub(crate) fn is_at_end(&self) -> bool {
        let is_cut = self.run.as_ref().is_some_and(|run| run.len > run.taken.end);
        !is_cut && self.position().is_some() && self.position() == self.info.samples
    }

    /// Where in the stream it got to, by its own count.
    fn position(&self) -> Option<u64> {
        self.first.map(|first| first + self.passed)
    }

    /// Whether it got to where the file says that the sound ends. `None` if the file does not say.
    pub(crate) fn is_complete(&self) -> Option<bool> {
        let samples = self.info.samples?;
        Some(self.position()? >= samples)
    }
}

impl Format {
    const fn of(header: &FrameHeader) -> Self {
        Self {
            rate: header.rate,
            channels: header.channels,
            bits: header.bits,
        }
    }

    /// Which samples of a run that starts then are in the time that is asked for. It goes to the nearest sample.
    fn samples_of(self, asked: Option<(Duration, Option<Duration>)>, start: Exact) -> Range<u64> {
        // What can't be counted is after everything else.
        let sample = |time: Duration| {
            let after = Exact::of_duration(time)?.minus(start)?;
            let sample = after.ticks_of(Clock::per_second(self.rate))?;
            Some(u64::try_from(sample).unwrap_or(0))
        };
        let (from, to) = asked.unwrap_or_default();
        let from = sample(from).unwrap_or(u64::MAX);
        from..to.and_then(sample).unwrap_or(u64::MAX).max(from)
    }
}

impl Run {
    fn advance(&mut self, samples: u64) -> Range<u64> {
        let start = self.len;
        self.len += samples;
        let within = |at: u64| at.clamp(start, self.len) - start;
        within(self.taken.start)..within(self.taken.end)
    }

    fn time_of(&self, sample: u64) -> Option<Exact> {
        let clock = Clock::per_second(self.format.rate);
        self.start.plus(Exact::new(sample, clock)?)
    }
}
