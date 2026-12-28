//! When the packets of an Opus stream play, going by the positions of its pages.
//!
//! A page only says when the last packet that ends on it is over, so the others are counted back from there. RFC 7845,
//! section 4, says what positions mean.

use std::mem;

use media_ogg::Page;
use media_types::{Packet, Payload};

use crate::ogg::lengths::Lengths;

/// A packet and how many samples it has, if that can be read.
type Counted = (Payload, Option<u32>);

/// Puts the packets of a stream on a timeline, in samples. The first starts at zero.
#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is one thing the pages said, and they go together in any way"
)]
pub(super) struct Timeline {
    /// The track they are said to be of.
    track: u32,

    /// Those whose time is known.
    placed: Vec<Packet>,

    /// The places of those among them that stand for others that are missing.
    missing: Vec<usize>,

    /// Those that follow them, until a page has a position.
    waiting: Vec<Counted>,

    /// From a position to a time here. `None` until there is a position.
    shift: Option<i64>,

    /// When the last that is placed is over.
    end: i64,

    /// How many samples the last one has that can be read.
    usual: Option<i64>,

    /// Whether pages are missing before the first one with sound.
    is_late: bool,

    /// Whether others are missing between those that are placed and those that wait.
    is_after_loss: bool,

    /// When the stream is, if its last page says that this is sooner.
    cut: Option<i64>,

    /// Whether the last page says that it is the last.
    has_ended: bool,

    /// Whether the last packet goes on in a page that is still to come.
    is_open: bool,

    /// Whether pages or parts of packets are missing, or positions are wrong.
    is_damaged: bool,
}

/// What became of a stream.
#[derive(Debug)]
pub(super) struct Finished {
    pub(super) packets: Vec<Packet>,

    /// The places of those that stand for others that are missing. They have no bytes.
    pub(super) missing: Vec<usize>,

    /// When it is over, if that is before the last packet is.
    pub(super) cut: Option<i64>,

    /// Whether it says that it ends where it does.
    pub(super) has_ended: bool,

    pub(super) is_damaged: bool,
}

impl Timeline {
    pub(super) const fn new(track: u32) -> Self {
        Self {
            track,
            placed: Vec::new(),
            missing: Vec::new(),
            waiting: Vec::new(),
            shift: None,
            end: 0,
            usual: None,
            is_late: false,
            is_after_loss: false,
            cut: None,
            has_ended: false,
            is_open: false,
            is_damaged: false,
        }
    }

    /// How many packets it has.
    pub(super) const fn len(&self) -> usize {
        self.placed.len() + self.waiting.len()
    }

    /// Whether the last page says that it is the last.
    pub(super) const fn has_ended(&self) -> bool {
        self.has_ended
    }

    /// Takes the next page of the stream, of whose packets `sounds` are sound.
    pub(super) fn add(&mut self, page: &Page, sounds: Vec<Counted>) {
        let is_after_loss = page.is_after_gap || page.is_after_broken;
        if is_after_loss && self.len() == 0 {
            // Who joins a live stream has its headers, and then the pages from that time on.
            self.is_late = true;
        } else if is_after_loss {
            self.is_damaged = true;
            self.is_after_loss = true;
            if self.shift.is_some() {
                self.follow_on();
            }
        }
        if self.has_ended && !sounds.is_empty() {
            // It was not the end, so all of what comes before is played.
            self.is_damaged = true;
            self.has_ended = false;
            self.cut = None;
        }
        self.waiting.extend(sounds);
        self.is_open = page.goes_on;

        let position = page.position.map(i64::try_from);
        self.is_damaged |= matches!(position, Some(Err(_)));
        if let Some(Ok(position)) = position {
            if !self.waiting.is_empty() {
                self.place(position, page);
            } else if let Some(shift) = self.shift
                && !self.has_ended
            {
                self.pass(position.saturating_add(shift), page);
            }
        }
        self.has_ended |= page.is_last;
    }

    /// Finds the times of those that wait, of which the last is over at `position`.
    fn place(&mut self, position: i64, page: &Page) {
        let mut lengths = Lengths::after(self.usual);
        lengths.is_after_loss = self.is_after_loss || self.is_late && self.shift.is_none();
        for &(_, samples) in &self.waiting {
            lengths.add(samples);
        }
        self.usual = lengths.usual;
        let shift = self.shift.unwrap_or_else(|| {
            let start = lengths.start(position, page.is_last);
            self.is_damaged |= start < 0;
            -start
        });
        self.shift = Some(shift);

        let over = position.saturating_add(shift);
        let late = over.saturating_sub(self.end.saturating_add(lengths.known));
        if late < 0 && page.is_last && over >= self.end {
            self.cut = Some(over);
        } else if late > -Lengths::STEP {
            let late = late.max(0);
            // What the others leave is the time of those that can't be read, and of those that are missing.
            let unheard = lengths.unheard(late);
            let unread = self.waiting.iter_mut();
            let unread = unread.filter(|(_, samples)| samples.is_none());
            for ((_, samples), length) in unread.zip(lengths.split(unheard)) {
                *samples = Some(length);
            }
            self.wait(late - unheard, page.range.start);
        } else {
            // They can't play before what came before them, and what follows goes by the same positions.
            self.is_damaged = true;
            self.shift = Some(shift.saturating_sub(late));
        }
        self.follow_on();
    }

    /// Takes the time at which the stream is `over` on a page on which no packet of sound ends that is there.
    fn pass(&mut self, over: i64, page: &Page) {
        let late = over.saturating_sub(self.end);
        let last = self.placed.last().and_then(|packet| packet.pts);
        if late < 0 && page.is_last && last.is_some_and(|last| over >= last) {
            self.cut = Some(over);
        } else if late > -Lengths::STEP && self.is_after_loss {
            self.wait(late.max(0), page.range.start);
        } else if !(1 - Lengths::STEP..Lengths::STEP).contains(&late) {
            self.is_damaged = true;
        }
    }

    /// Has nothing play for so many samples after those that are placed. If packets were lost there, before byte `at`, one
    /// without any bytes takes their place, so that they are known to be missing.
    fn wait(&mut self, samples: i64, at: u64) {
        if mem::take(&mut self.is_after_loss) {
            let samples = samples.saturating_add(Lengths::STEP / 2) / Lengths::STEP * Lengths::STEP;
            if samples > 0
                && let Some(nothing) = Payload::contiguous(at, 0)
            {
                self.missing.push(self.placed.len());
                self.push(nothing, samples);
            }
        } else if samples >= Lengths::STEP {
            self.end = self.end.saturating_add(samples);
        }
    }

    /// Has all that wait play one after another.
    fn follow_on(&mut self) {
        for (payload, samples) in mem::take(&mut self.waiting) {
            self.push(payload, samples.unwrap_or(0).into());
        }
    }

    /// Has one more play after the others.
    fn push(&mut self, payload: Payload, samples: i64) {
        let mut packet = Packet::new(self.track, payload);
        packet.pts = Some(self.end);
        packet.dts = Some(self.end);
        packet.duration = Some(samples.unsigned_abs());
        packet.key = true;
        self.placed.push(packet);
        self.end = self.end.saturating_add(samples);
    }

    /// What there is once all pages were taken.
    pub(super) fn finish(mut self) -> Finished {
        self.follow_on();
        Finished {
            packets: self.placed,
            missing: self.missing,
            cut: self.cut,
            has_ended: self.has_ended,
            is_damaged: self.is_damaged || self.is_open,
        }
    }
}
