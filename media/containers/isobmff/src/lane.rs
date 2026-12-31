//! One track of a new file, as its samples are added.

use alloc::vec::Vec;
use core::num::NonZeroU32;
use core::ops::{BitOr, Range};

use media_types::{Clock, Discard, Edit, Packet};

use crate::encode::{Atoms, Runs};
use crate::field::{Field, words};
use crate::moof::{Fragments, Start};
use crate::part::Part;
use crate::preface::{Kept, TrackPreface, Unit};
use crate::samples::Packets;
use crate::timeline::{Length, Timeline};
use crate::{Atom, Code, Samples, WriteError};

/// A track and the tables that describe its samples. In a file with fragments these are only of the open one.
#[derive(Debug)]
pub(crate) struct Lane {
    preface: TrackPreface,

    /// The samples that some atoms in `stbl` are about, as long as those added are the same.
    source: Option<Source>,

    table: Table,

    /// What else there is if the file has fragments.
    part: Option<Part>,

    /// Whether it has any samples.
    is_begun: bool,

    chunks: Vec<Chunk>,

    /// Size of the last chunk.
    filled: u64,

    /// Whether all are uncompressed sound, whose samples a file does not have to list.
    frames: bool,

    /// When the first sample decodes.
    base: i64,

    /// When a sample after the last would decode.
    next: i64,

    /// When the first thing that is shown starts, which can be before it would decode.
    start: i64,

    /// When the last thing that is shown ends.
    end: i64,

    /// How many samples the last packet became.
    latest: u32,
}

/// What is said of each sample.
#[derive(Debug)]
struct Table {
    /// How many there are.
    count: u32,

    durations: Runs<u32>,

    /// How long after decoding samples are presented.
    shifts: Runs<i32>,

    sizes: Runs<u32>,

    /// Whether decoding can start there.
    keys: Runs<bool>,

    /// How many samples it can start at.
    key_count: u32,
}

impl Table {
    const fn new() -> Self {
        Self {
            count: 0,
            durations: Runs::new(),
            shifts: Runs::new(),
            sizes: Runs::new(),
            keys: Runs::new(),
            key_count: 0,
        }
    }

    /// Adds the samples of a packet.
    fn push(&mut self, fit: &Fit, key: bool) {
        if let Some(stretched) = fit.stretched {
            self.durations.set_last(stretched);
        }
        self.durations.push(fit.count, fit.duration);
        if fit.last != fit.duration {
            self.durations.set_last(fit.last);
        }
        self.shifts.push(fit.count, fit.shift);
        self.sizes.push(fit.count, fit.size);
        self.keys.push(fit.count, key);
        self.key_count += if key { fit.count } else { 0 };
        self.count += fit.count;
    }
}

/// Samples stored one after another.
#[derive(Clone, Copy, Debug)]
struct Chunk {
    /// Where they start, counted from the start of the frames.
    at: u64,

    samples: u32,

    setup: u32,
}

/// A packet that was found to be fit to add.
struct Fit {
    /// How many samples it becomes.
    count: u32,

    /// How long each lasts.
    duration: u32,

    /// How long the last one does.
    last: u32,

    /// How large each is.
    size: u32,

    shift: i32,

    dts: i64,

    pts: i64,

    /// When a sample after it would decode.
    next: i64,

    /// When it stops being shown.
    end: i64,

    /// How much later it comes than the last one ended.
    gap: i64,

    /// How long the sample before it has to last to make up for that.
    stretched: Option<u32>,
}

/// Samples of the source, to find out whether those of the new file are the same.
#[derive(Debug)]
struct Source {
    packets: Packets<'static>,

    /// How far the offsets of packets added are from those here. That is not zero if the file did not
    /// start at 0.
    moved: Option<i128>,
}

impl Source {
    fn new(samples: Samples) -> Self {
        Self {
            packets: samples.into_packets(),
            moved: None,
        }
    }

    /// Whether `packet` is the next one.
    fn is_next(&mut self, packet: &Packet) -> bool {
        let Some(mut own) = self.packets.next() else {
            return false;
        };
        let start = |packet: &Packet| {
            let first = packet.payload.ranges().next();
            first.map_or(0, |range| i128::from(range.start))
        };
        let moved = start(packet) - start(&own);
        let place = |range: Range<u64>| i128::from(range.start)..i128::from(range.end);
        let there = own.payload.ranges().map(place);
        let there = there.map(|range| range.start + moved..range.end + moved);
        let is_there = there.eq(packet.payload.ranges().map(place));
        own.track = packet.track;
        own.payload = packet.payload.clone();
        *self.moved.get_or_insert(moved) == moved && is_there && own == *packet
    }
}

impl Lane {
    /// Size from which a chunk takes no more packets.
    const CHUNK: u64 = 1 << 20;

    pub(crate) fn new(mut preface: TrackPreface) -> Self {
        // Without anything that is about them there is no use in comparing samples.
        let source = preface.source.take();
        let source = source.filter(|_| !preface.in_stbl.is_empty());
        Self {
            preface,
            source: source.map(Source::new),
            table: Table::new(),
            part: None,
            is_begun: false,
            chunks: Vec::new(),
            filled: 0,
            frames: true,
            base: 0,
            next: 0,
            start: 0,
            end: 0,
            latest: 0,
        }
    }

    /// The same for a file with fragments.
    pub(crate) fn fragmented(mut preface: TrackPreface) -> Result<Self, WriteError> {
        let part = Part::new(&mut preface)?;
        let mut lane = Self::new(preface);
        lane.part = Some(part);
        Ok(lane)
    }

    pub(crate) const fn id(&self) -> u32 {
        self.preface.id
    }

    pub(crate) const fn clock(&self) -> Clock {
        self.preface.clock
    }

    /// A streaming initialization section must be self-contained, even
    /// for sample descriptions that no packet in the selection uses.
    pub(crate) fn has_external(&self) -> bool {
        self.preface
            .setups
            .iter()
            .any(|unit| matches!(unit, Unit::External))
    }

    pub(crate) fn is_video(&self) -> bool {
        self.preface.handler == Code::VIDE
    }

    /// How much of it counts towards the limit of what a reader lists, without its edits.
    pub(crate) const fn listed(&self) -> usize {
        self.preface.listed
    }

    /// Adds a packet. Returns where time was moved to the sample before: when that ended, and how much later
    /// what follows comes.
    pub(crate) fn add(&mut self, packet: &Packet) -> Result<[(i64, i64); 2], WriteError> {
        let fit = self.fit(packet)?;
        let late = i64::from(fit.last) - i64::from(fit.duration);
        let ended = fit.next.checked_sub(late).ok_or(WriteError::TimeRange)?;
        let gaps = [(self.next, fit.gap), (ended, late)];
        if let Some(part) = &mut self.part {
            if fit.count > Fragments::MOST_SAMPLES {
                return Err(WriteError::TooLarge(Code::MOOF));
            }
            let begun = self.is_begun.then_some((self.base, self.start));
            let place = part.placed(begun, fit.dts, fit.pts);
            let place = place.ok_or(WriteError::TimeRange)?;
            place.check(fit.pts, fit.end, fit.next)?;
            let change = if fit.stretched.is_some() { fit.gap } else { 0 };
            part.record(i128::from(fit.next) + i128::from(fit.shift), change);
            part.place = place;
            part.open.setup = packet.setup;
            part.open.stored += packet.payload.stored_len();
            part.open.add(fit.count, [fit.dts, fit.pts], packet.key);
        }

        if self.source.as_mut().is_some_and(|own| !own.is_next(packet)) {
            self.source = None;
        }
        if !self.is_begun {
            self.is_begun = true;
            self.base = fit.dts;
            self.start = fit.pts;
            self.end = fit.end;
        }
        self.table.push(&fit, packet.key);
        self.next = fit.next;
        self.start = self.start.min(fit.pts);
        self.end = self.end.max(fit.end);
        let setup = &self.preface.setups[packet.setup as usize];
        self.frames &= matches!(setup, Unit::Frames { .. });
        self.latest = fit.count;
        Ok(gaps)
    }

    /// Says that the bytes of the packet added last will be `at` bytes after the start of the frames. `joins`
    /// says that the bytes before it are this track's too.
    pub(crate) fn place(&mut self, packet: &Packet, at: u64, joins: bool) {
        let size = packet.payload.stored_len();
        let room = joins && self.filled.saturating_add(size) <= Self::CHUNK;
        match self.chunks.last_mut() {
            Some(chunk) if room && chunk.setup == packet.setup => {
                chunk.samples += self.latest;
                self.filled += size;
            }
            _ => {
                self.chunks.push(Chunk {
                    at,
                    samples: self.latest,
                    setup: packet.setup,
                });
                self.filled = size;
            }
        }
    }

    /// Works out what `packet` becomes, or why it can't be added.
    fn fit(&self, packet: &Packet) -> Result<Fit, WriteError> {
        let setup = self.preface.setups.get(packet.setup as usize);
        let unit = setup.ok_or(WriteError::UnknownSetup(packet.setup))?;
        if packet.discard != Discard::default() {
            return Err(WriteError::Discard);
        }
        let (Some(mut dts), Some(pts), Some(duration)) = (packet.dts, packet.pts, packet.duration)
        else {
            return Err(WriteError::Untimed);
        };
        let narrow_shift = |pts: i64, dts: i64| {
            let shift = pts.checked_sub(dts).and_then(|by| i32::try_from(by).ok());
            shift.ok_or(WriteError::TimeRange)
        };
        let mut shift = narrow_shift(pts, dts)?;
        let next = dts.checked_add_unsigned(duration);
        let end = pts.checked_add_unsigned(duration);
        let (next, end) = next.zip(end).ok_or(WriteError::TimeRange)?;

        let stored = packet.payload.stored_len();
        let (count, size, ticks) = match *unit {
            Unit::Packet => (1, stored, None),
            Unit::Frames { size, ticks } => {
                let size = u64::from(size.get());
                if stored == 0 || !stored.is_multiple_of(size) || shift != 0 {
                    return Err(WriteError::UnevenSound);
                }
                (stored / size, size, ticks)
            }
            Unit::Group => return Err(WriteError::Grouped),
            Unit::External => return Err(WriteError::External),
        };
        let too_large = WriteError::TooLarge(Code::STSZ);
        let narrow = |value: u64| u32::try_from(value).map_err(|_| too_large.clone());
        let count = narrow(count)?;
        self.table
            .count
            .checked_add(count)
            .ok_or(too_large.clone())?;
        let divided = Self::divide(duration, count, ticks);
        let (mut each, mut last) = divided.ok_or(WriteError::UnevenSound)?;

        let gap = if self.is_begun {
            dts.checked_sub(self.next).ok_or(WriteError::TimeRange)?
        } else {
            0
        };
        // Text would stay up, or something unknown happen, for longer than was meant.
        let bends = matches!(self.preface.handler, Code::SOUN | Code::VIDE | Code::AUXV);
        let bent = |ticks: u64| {
            let lasting = i64::try_from(ticks)
                .ok()
                .and_then(|ticks| ticks.checked_add(gap));
            let lasting = lasting.ok_or(WriteError::TimeRange)?;
            let lasting = u64::try_from(lasting).map_err(|_| WriteError::Backwards)?;
            if bends {
                Ok(lasting)
            } else {
                Err(WriteError::Gap)
            }
        };
        let mut stretched = None;
        match self.table.durations.last() {
            _ if gap == 0 => {}
            Some(before) => {
                let lasting = u32::try_from(bent(before.into())?);
                stretched = Some(lasting.map_err(|_| WriteError::TimeRange)?);
            }
            // The sample before is in a fragment that can't be changed any more. If this one comes later, its
            // own fragment says so. If earlier, it is this one that is made shorter.
            None if gap > 0 => {
                bent(0)?;
            }
            None if matches!(unit, Unit::Frames { .. }) => return Err(WriteError::Backwards),
            None => {
                each = bent(each)?;
                last = each;
                dts = self.next;
                shift = narrow_shift(pts, dts)?;
            }
        }
        // The whole track has to fit in 64 bits of ticks from 0 on.
        let base = if self.is_begun { self.base } else { dts };
        next.checked_sub(base).ok_or(WriteError::TimeRange)?;
        Ok(Fit {
            count,
            duration: u32::try_from(each).map_err(|_| WriteError::TimeRange)?,
            last: u32::try_from(last).map_err(|_| WriteError::TimeRange)?,
            size: narrow(size)?,
            shift,
            dts,
            pts,
            next,
            end,
            gap,
            stretched,
        })
    }

    /// How long each of `count` samples lasts if together they last `duration`, and how long the last one
    /// does. Each lasts `ticks` if that is given and leaves something for the last.
    fn divide(duration: u64, count: u32, ticks: Option<NonZeroU32>) -> Option<(u64, u64)> {
        let known = ticks.and_then(|ticks| {
            let ticks = u64::from(ticks.get());
            let last = duration.checked_sub(ticks * u64::from(count - 1))?;
            Some((ticks, last))
        });
        let each = duration / u64::from(count);
        let even = duration.is_multiple_of(count.into());
        known.or(even.then_some((each, each)))
    }

    /// Takes out what does not hold in the new file, whose tracks have these `ids`.
    pub(crate) fn settle(&mut self, ids: &[u32], left_out: &mut Vec<Atom>) {
        if let Some(part) = &mut self.part {
            left_out.append(&mut part.left_out);
        }
        let same = self.source.take();
        let same = same.is_some_and(|mut own| own.packets.next().is_none());
        self.preface.in_stbl.retain(|kept| {
            let is_said = self.part.is_some() || same;
            let holds = is_said && !matches!(kept.atom.code, Code::SAIZ | Code::SAIO);
            if !holds {
                left_out.push(kept.atom.clone());
            }
            holds
        });
        self.preface.in_trak.retain_mut(|kept| {
            kept.atom.code != Code::TREF || Self::keep_references(kept, ids, left_out)
        });
    }

    /// Takes tracks that are not among `ids` out of `tref`. Returns whether anything is left.
    fn keep_references(tref: &mut Kept, ids: &[u32], left_out: &mut Vec<Atom>) -> bool {
        let field = Field {
            atom: tref.atom.clone(),
            bytes: &tref.body,
        };
        let mut references = Atoms::default();
        for child in field.children() {
            let Ok(child) = child else {
                left_out.push(tref.atom.clone());
                return false;
            };
            let stored = child.bytes.as_chunks::<4>().0;
            let kept = stored.iter().filter(|id| ids.contains(&words::<1>(*id)[0]));
            let kept: Vec<_> = kept.copied().collect();
            if kept.len() < stored.len() {
                left_out.push(child.atom.clone());
            }
            if !kept.is_empty() {
                references.atom(child.code(), kept.as_flattened());
            }
        }
        tref.body = references.into_bytes();
        !tref.body.is_empty()
    }

    /// Its edits as the new file will state them.
    pub(crate) fn timeline(&self) -> Result<Timeline, WriteError> {
        if let Some(part) = &self.part {
            return part.place.timeline();
        }
        let moved = self.moved();
        let shifts = self.table.shifts.rows().iter();
        let mut shifts = shifts.map(|&(_, shift)| i64::from(shift).checked_add(moved));
        if shifts.any(|shift| shift.is_none_or(|shift| i32::try_from(shift).is_err())) {
            return Err(WriteError::TimeRange);
        }
        let preface = &self.preface;
        let origin = self.base - moved;
        Timeline::new(&preface.edits, preface.clock, origin, self.end)
    }

    /// How much more presentation times are delayed than in the source. The first sample now decodes at
    /// 0, and what is shown before that must not come before 0. What the source had before its own 0 was
    /// not shown, unless an edit starts there.
    fn moved(&self) -> i64 {
        let edits = self.preface.edits.iter().filter_map(Edit::start);
        let shown = edits.fold(0, i64::min);
        let first = self.start.max(shown);
        self.base.saturating_sub(first).max(0)
    }

    /// How long its samples last together, in its own clock. A wait before the first is not part of it.
    const fn ticks(&self) -> u64 {
        // That these are in order, and the difference fits, was checked for each packet.
        self.next.abs_diff(self.base)
    }

    /// How long it is as presented, in ticks of `clock`.
    pub(crate) fn duration(
        &self,
        timeline: &Timeline,
        clock: Clock,
        streaming: bool,
    ) -> Result<u64, WriteError> {
        if let Some(part) = &self.part {
            if !self.is_begun {
                // The track still writes its edit list.
                timeline.duration(clock)?;
                return Ok(0);
            }
            let end = if streaming { part.end()? } else { self.end };
            return part.place.duration(end, clock).ok_or(WriteError::TimeRange);
        }
        let samples = Length::new(self.ticks(), self.preface.clock);
        let samples = || samples.ticks_of(clock).ok_or(WriteError::TimeRange);
        timeline.duration(clock)?.map_or_else(samples, Ok)
    }

    /// The one size that all samples have, if the file can say so.
    fn fixed_size(&self) -> Option<u32> {
        let &[(_, size)] = self.table.sizes.rows() else {
            return None;
        };
        let preface = &self.preface;
        // For sound a size of 1 can mean something else, and 0 stands for a list of sizes. If packets
        // had a size each, they keep it, or a reader could take several of them for one.
        let clear = size > 1 || (size == 1 && preface.handler != Code::SOUN);
        (self.frames || (clear && !preface.uncompressed)).then_some(size)
    }

    /// How many bytes its tables take, or somewhat more.
    pub(crate) fn tables_len(&self) -> u64 {
        let rows = self.table.durations.rows().len() + self.table.shifts.rows().len();
        let count = u64::from(self.table.count);
        let sizes = self.fixed_size().map_or(count, |_| 0);
        let keys =
            u64::from(self.table.key_count) * u64::from(self.table.key_count < self.table.count);
        (8 * rows + 20 * self.chunks.len()) as u64 + 4 * (sizes + keys)
    }

    /// How many bytes [`Lane::write`] takes, or somewhat more.
    pub(crate) fn len(&self, timeline: &Timeline) -> u64 {
        let preface = &self.preface;
        let kept = [
            &preface.in_trak,
            &preface.in_mdia,
            &preface.in_minf,
            &preface.in_stbl,
        ];
        let kept: usize = kept.into_iter().flatten().map(Kept::len).sum();
        let fixed = 1024 + preface.entries.len() + preface.header.len() + preface.media.len();
        (kept + fixed + timeline.len()) as u64 + self.tables_len()
    }

    /// Writes `trak`. `frames` is where the frames start in the new file, and `wide` says that
    /// places in it take 64 bits.
    pub(crate) fn write(
        &self,
        out: &mut Atoms,
        timeline: &Timeline,
        (clock, duration): (Clock, u64),
        (frames, wide): (u64, bool),
        quicktime: bool,
    ) {
        let preface = &self.preface;
        let trak = out.open(Code::TRAK);
        preface.header.write_lasting(out, Code::TKHD, duration);
        timeline.write(out, clock);
        Kept::write_all(&preface.in_trak, out);
        let mdia = out.open(Code::MDIA);
        preface.media.write_lasting(out, Code::MDHD, self.ticks());
        Kept::write_all(&preface.in_mdia, out);
        let minf = out.open(Code::MINF);
        Kept::write_all(&preface.in_minf, out);
        let stbl = out.open(Code::STBL);
        out.atom(Code::STSD, &preface.entries);
        self.write_tables(out, (frames, wide), quicktime);
        Kept::write_all(&preface.in_stbl, out);
        self.write_preroll(out);
        for open in [stbl, minf, mdia, trak] {
            out.close(open);
        }
    }

    /// What the open fragment has of it, if anything.
    pub(crate) fn part(&self) -> Option<&Part> {
        self.part.as_ref().filter(|part| part.open.count > 0)
    }

    /// How many samples the last packet became.
    pub(crate) const fn latest(&self) -> u32 {
        self.latest
    }

    /// Whether a packet with this setup has to be in another fragment than what is in the open one.
    pub(crate) fn differs(&self, setup: u32) -> bool {
        self.part().is_some_and(|part| part.open.setup != setup)
    }

    /// How it goes on in the open fragment, if it does.
    pub(crate) fn fragment_start(&self) -> Option<Start> {
        self.part.as_ref().and_then(Part::start)
    }

    /// A fragment boundary in the exact movie clock.
    pub(crate) fn boundary(&self, at: u64, clock: Clock) -> Option<u64> {
        self.part.as_ref()?.place.boundary(at, clock)
    }

    /// When the last thing that is shown ends, in the file's time.
    pub(crate) fn shown_until(&self) -> u64 {
        let part = self.part.as_ref();
        part.map_or(0, |part| part.place.shown(self.end))
    }

    /// Ends its part of a fragment.
    pub(crate) fn close_fragment(&mut self) {
        self.table = Table::new();
        if let Some(part) = &mut self.part {
            part.close();
        }
    }

    /// Writes `traf` if the open fragment has any of its samples. Their data starts `at` bytes after the start of
    /// `moof`. Returns how much that is.
    pub(crate) fn write_fragment(&self, out: &mut Atoms, at: u64) -> u64 {
        let Some(part) = self.part() else {
            return 0;
        };
        let table = &self.table;
        let traf = out.open(Code::TRAF);

        // What all samples have in common is said once.
        let duration = table.durations.single();
        let size = self.fixed_size();
        // Often only the first one can be decoded alone.
        let (key, first) = match *table.keys.rows() {
            [(_, key)] => (Some(key), None),
            [(1, first), (_, key)] => (Some(key), Some(first)),
            _ => (None, None),
        };
        let common = [duration, size, key.map(Self::flags)];
        let [has_duration, has_size, has_flags] = common.map(|value| value.is_some());
        // Places count from the start of `moof`, and the entry is given.
        let flags = Self::bits(&[
            (true, 0x2_0002),
            (has_duration, 0x8),
            (has_size, 0x10),
            (has_flags, 0x20),
        ]);
        let tfhd = out.open(Code::TFHD);
        out.words(&[flags, self.preface.id, part.open.setup + 1]);
        common.iter().flatten().for_each(|&value| out.word(value));
        out.close(tfhd);

        let tfdt = out.open(Code::TFDT);
        out.raw(&[1, 0, 0, 0]);
        out.time(part.place.of(part.open.dts).unsigned_abs(), true);
        out.close(tfdt);

        let shifts = table.shifts.rows().iter();
        let is_shifted = shifts.clone().any(|&(_, shift)| shift != 0);
        // Version 1 allows negative numbers.
        let is_signed = shifts.clone().any(|&(_, shift)| shift < 0);
        let flags = Self::bits(&[
            (is_signed, 0x100_0000),
            (true, 0x1),
            (first.is_some(), 0x4),
            (!has_duration, 0x100),
            (!has_size, 0x200),
            (!has_flags, 0x400),
            (is_shifted, 0x800),
        ]);
        let trun = out.open(Code::TRUN);
        let at = u32::try_from(at).expect("a fragment is not that large");
        out.words(&[flags, table.count, at]);
        if let Some(key) = first {
            out.word(Self::flags(key));
        }
        if !has_duration || !has_size || !has_flags || is_shifted {
            let samples = table.durations.each().zip(table.sizes.each());
            let more = table.keys.each().zip(table.shifts.each());
            for ((duration, size), (key, shift)) in samples.zip(more) {
                let row = [
                    (!has_duration).then_some(duration),
                    (!has_size).then_some(size),
                    (!has_flags).then_some(Self::flags(key)),
                    is_shifted.then_some(shift.cast_unsigned()),
                ];
                row.into_iter().flatten().for_each(|value| out.word(value));
            }
        }
        out.close(trun);
        part.write_groups(out);
        out.close(traf);
        part.open.stored
    }

    /// All the bits that are to be set.
    fn bits(bits: &[(bool, u32)]) -> u32 {
        let set = bits.iter().filter(|(is_set, _)| *is_set);
        set.fold(0, |all, &(_, bit)| all.bitor(bit))
    }

    /// What a fragment says of a sample that decoding can start with, or not.
    const fn flags(key: bool) -> u32 {
        // That it depends on no others, or that decoding can't start there.
        if key { 0x200_0000 } else { 0x1_0000 }
    }

    /// Says of all samples how many before them have to be decoded first, if any do.
    fn write_preroll(&self, out: &mut Atoms) {
        if self.preface.preroll == 0 {
            return;
        }
        let distance = 0_u16.wrapping_sub(self.preface.preroll);
        let roll = b"roll";
        let sgpd = out.open(Code::SGPD);
        // Version 1, in which every description takes this many bytes. There is one.
        out.raw(&[1, 0, 0, 0]);
        out.raw(roll);
        out.word(2);
        out.word(1);
        out.raw(&distance.to_be_bytes());
        out.close(sgpd);
        let sbgp = out.open(Code::SBGP);
        out.word(0);
        out.raw(roll);
        let is_used = self.table.count > 0;
        out.word(is_used.into());
        if is_used {
            out.word(self.table.count);
            out.word(1);
        }
        out.close(sbgp);
    }

    fn write_tables(&self, out: &mut Atoms, (frames, wide): (u64, bool), quicktime: bool) {
        let durations = self.table.durations.rows().iter();
        out.table(
            Code::STTS,
            0,
            durations.map(|&(count, ticks)| [count, ticks]),
        );

        let moved = self.moved();
        let shifts = self.table.shifts.rows().iter();
        let shifts = shifts.map(|&(count, shift)| (count, i64::from(shift) + moved));
        if shifts.clone().any(|(_, shift)| shift != 0) {
            // QuickTime has no version 1, and there version 0 allows negative numbers.
            let signed = !quicktime && shifts.clone().any(|(_, shift)| shift < 0);
            let narrow = |shift| i32::try_from(shift).expect("it was found to fit");
            let rows = shifts.map(|(count, shift)| [count, narrow(shift).cast_unsigned()]);
            out.table(Code::CTTS, signed.into(), rows);
        }

        if self.table.key_count < self.table.count {
            let stss = out.open(Code::STSS);
            out.word(0);
            out.word(self.table.key_count);
            let mut number = 0;
            for &(alike, key) in self.table.keys.rows() {
                if key {
                    (1..=alike).for_each(|nth| out.word(number + nth));
                }
                number += alike;
            }
            out.close(stss);
        }

        let mut runs: Vec<[u32; 3]> = Vec::new();
        for (number, chunk) in (1..).zip(&self.chunks) {
            let entry = chunk.setup + 1;
            let alike = runs
                .last()
                .is_some_and(|&[_, samples, last]| (samples, last) == (chunk.samples, entry));
            if !alike {
                runs.push([number, chunk.samples, entry]);
            }
        }
        out.table(Code::STSC, 0, runs.into_iter());

        let stsz = out.open(Code::STSZ);
        let fixed = self.fixed_size();
        out.word(0);
        out.word(fixed.unwrap_or(0));
        out.word(self.table.count);
        if fixed.is_none() {
            for &(alike, size) in self.table.sizes.rows() {
                (0..alike).for_each(|_| out.word(size));
            }
        }
        out.close(stsz);

        let offsets = out.open(if wide { Code::CO64 } else { Code::STCO });
        out.word(0);
        out.count(self.chunks.len());
        for chunk in &self.chunks {
            out.time(frames + chunk.at, wide);
        }
        out.close(offsets);
    }
}
