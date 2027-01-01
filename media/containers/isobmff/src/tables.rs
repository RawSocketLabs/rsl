//! The tables in `stbl` that describe samples.

use alloc::vec::Vec;
use core::cmp;
use core::iter;
use core::ops::{BitAnd, Shr};

use media_types::{Packet, Payload};

use crate::entry::Pack;
use crate::field::{Field, Notes, words};
use crate::track::Parts;
use crate::{Code, Entry, Error, ErrorKind, Stretch};

/// Latest decode time accepted. It leaves room to add any 32-bit offset for presentation.
pub(crate) const LAST_TICK: u64 = i64::MAX as u64 - (1 << 32);

/// Last byte offset accepted. A size can be added to it without leaving 64 bits.
pub(crate) const LAST_BYTE: u64 = i64::MAX as u64;

/// The samples that `moov` describes. Only rows that can be used are kept, so walking through them
/// can't fail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Tables {
    /// How many samples can be used.
    pub(crate) count: u64,

    /// When a sample after these would decode, unless some of them had to be left out.
    pub(crate) end: Option<u64>,

    /// How many samples in a row last how long.
    durations: Vec<(u32, u32)>,

    /// How many samples in a row are presented how long after decoding. For any after them that can't
    /// be told.
    shifts: Vec<(u32, i32)>,

    sizes: Sizes,

    /// Where chunks start.
    chunks: Vec<u64>,

    runs: Vec<ChunkRun>,

    /// Numbers, from 1, of the samples that decoding can start at. `None` if it can at all.
    sync: Option<Vec<u32>>,
}

/// How `moov` states the size of samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SampleSize {
    /// One for all of them.
    Fixed(u32),

    /// One for each.
    Each,

    /// It describes none.
    Unstated,
}

/// Sizes of samples.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Sizes {
    Fixed(u32),
    Each(Vec<u32>),

    /// As stored in `stz2`, so that 4-bit sizes don't take eight times the memory.
    Small {
        /// 4, 8 or 16.
        bits: u8,

        bytes: Vec<u8>,
    },
}

/// Chunks in a row that are alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ChunkRun {
    /// The first of them, counted from 0.
    first: u64,

    /// Samples in each.
    samples: u32,

    /// Which entry describes them.
    setup: u32,

    pack: Option<Pack>,
}

/// How many samples every table read so far describes.
struct Usable {
    /// How many the file says it has.
    declared: u64,

    count: u64,
}

impl Usable {
    /// Whether the first `covered` samples are all there are.
    const fn is_all(&self, covered: u64) -> bool {
        covered >= self.declared
    }

    /// Takes into account a table that is good for `covered` samples. What ends it is at `at`, and
    /// is a fault even after the last sample if `broken`.
    fn limit(&mut self, table: Code, covered: u64, at: u64, broken: bool, notes: &mut Notes) {
        if !self.is_all(covered) {
            let from = covered;
            notes.fault(Error::new(at, ErrorKind::Samples { table, from }));
            self.count = cmp::min(self.count, covered);
        } else if broken {
            notes.fault(Error::new(at, ErrorKind::BadValue(table)));
        }
    }

    /// Reports a table that goes on after the last sample.
    fn surplus(&self, table: &Field<'_>, covered: u64, notes: &mut Notes) {
        if covered > self.declared {
            notes.fault(table.atom.error(ErrorKind::Surplus(table.code())));
        }
    }
}

impl Sizes {
    /// Reads `stsz`. Also gives how many samples it says there are, and how many it has sizes for.
    fn read(stsz: &Field<'_>) -> Result<(Self, u64, u64), Error> {
        let head = stsz.after(4)?;
        let (fixed, rest) = head.bytes.split_first_chunk().ok_or(stsz.bad())?;
        let count = rest.first_chunk().ok_or(stsz.bad())?;
        let (fixed, count) = (u32::from_be_bytes(*fixed), u32::from_be_bytes(*count));
        if fixed > 0 {
            let most = LAST_BYTE / u64::from(fixed);
            let count = u64::from(count);
            return Ok((Self::Fixed(fixed), count, cmp::min(count, most)));
        }
        let table = stsz.table::<4>(8)?;
        let sizes: Vec<_> = table
            .rows
            .iter()
            .map(|row| u32::from_be_bytes(*row))
            .collect();
        let present = sizes.len() as u64;
        Ok((Self::Each(sizes), count.into(), present))
    }

    /// The same for `stz2`.
    fn read_small(stz2: &Field<'_>) -> Result<(Self, u64, u64), Error> {
        let head = stz2.after(7)?;
        let (&bits, rest) = head.bytes.split_first().ok_or(stz2.bad())?;
        let (count, bytes) = rest.split_first_chunk().ok_or(stz2.bad())?;
        if !matches!(bits, 4 | 8 | 16) {
            return Err(stz2.bad());
        }
        let count = u64::from(u32::from_be_bytes(*count));
        let present = cmp::min(count, bytes.len() as u64 * 8 / u64::from(bits));
        let bytes = bytes.to_vec();
        Ok((Self::Small { bits, bytes }, count, present))
    }

    /// Bytes that `count` samples from `first` on take, which must have sizes.
    fn total(&self, first: u64, count: u64) -> u64 {
        match self {
            Self::Fixed(size) => count * u64::from(*size),
            _ => (first..first + count)
                .map(|index| u64::from(self.get(index)))
                .sum(),
        }
    }

    /// Size of sample `index`, which must be one that has a size.
    fn get(&self, index: u64) -> u32 {
        let index = usize::try_from(index).expect("each has a place in memory");
        match self {
            Self::Fixed(size) => *size,
            Self::Each(sizes) => sizes[index],
            Self::Small { bits: 4, bytes } => {
                let shift = if index % 2 == 0 { 4u32 } else { 0 };
                let pair: u8 = bytes[index / 2].shr(shift);
                pair.bitand(0xF).into()
            }
            Self::Small { bits: 8, bytes } => bytes[index].into(),
            Self::Small { bytes, .. } => u16::from_be_bytes(bytes.as_chunks().0[index]).into(),
        }
    }
}

/// Chunks and what is in them.
struct Layout {
    chunks: Vec<u64>,
    runs: Vec<ChunkRun>,
}

impl Layout {
    /// How many samples the first `chunks` chunks hold.
    fn samples_in(&self, chunks: u64) -> u64 {
        let ends = self.runs.iter().skip(1).map(|next| next.first);
        let ends = ends.chain([u64::MAX]);
        self.runs
            .iter()
            .zip(ends)
            .map(|(run, end)| {
                let alike = cmp::min(end, chunks).saturating_sub(run.first);
                alike * u64::from(run.samples)
            })
            .sum()
    }

    /// Reads where chunks are and what they hold, as far as `usable` samples need it.
    fn read(
        [stsc, stco]: [&Field<'_>; 2],
        entries: &[Entry],
        sizes: &Sizes,
        origin: u64,
        usable: &mut Usable,
        notes: &mut Notes,
    ) -> Result<Self, Error> {
        // The first offset that can't be used, if any, ends the list.
        let place = |stored: u64| stored.checked_add(origin).filter(|&at| at <= LAST_BYTE);
        let (chunks, bad_offset) = if stco.code() == Code::STCO {
            let table = stco.table::<4>(4)?;
            let stored = table.rows.iter().map(|row| u32::from_be_bytes(*row).into());
            let chunks: Vec<_> = stored.map_while(place).collect();
            let bad = (chunks.len() < table.rows.len()).then(|| table.row_at(chunks.len()));
            (chunks, bad.or(table.is_cut().then_some(stco.atom.at)))
        } else {
            let table = stco.table::<8>(4)?;
            let stored = table.rows.iter().map(|row| u64::from_be_bytes(*row));
            let chunks: Vec<_> = stored.map_while(place).collect();
            let bad = (chunks.len() < table.rows.len()).then(|| table.row_at(chunks.len()));
            (chunks, bad.or(table.is_cut().then_some(stco.atom.at)))
        };
        let mut layout = Self {
            chunks,
            runs: Vec::new(),
        };

        // The same for the first row that can't, which also limits how many chunks are known.
        let table = stsc.table::<12>(4)?;
        let mut known = u64::MAX;
        let mut fault = (stsc.code(), stsc.atom.at);
        let mut broken = false;
        for (index, row) in table.rows.iter().enumerate() {
            let [first, samples, entry] = words(row);
            let first = u64::from(first).checked_sub(1);
            let last = layout.runs.last().map(|run| run.first);
            let follows = last.map_or(first == Some(0), |last| first > Some(last));
            let Some(first) = first.filter(|_| follows) else {
                known = last.map_or(0, |last| last + 1);
                fault.1 = table.row_at(index);
                broken = true;
                break;
            };
            let setup = entry.checked_sub(1);
            let entry = setup.and_then(|setup| entries.get(setup as usize));
            let pack = match (entry, sizes) {
                (Some(entry), Sizes::Fixed(size)) => entry.shape.pack(*size),
                _ => None,
            };
            let whole = pack.is_none_or(|pack| samples % pack.samples == 0);
            let spoiler = match (entry, sizes) {
                (Some(entry), _) if entry.external => Some(Code::DREF),
                (Some(entry), Sizes::Fixed(size)) if entry.shape.is_unclear(*size) => {
                    Some(Code::STSD)
                }
                (Some(_), _) if whole => None,
                _ => Some(stsc.code()),
            };
            let (Some(setup), None) = (setup, spoiler) else {
                known = first;
                fault = (spoiler.unwrap_or(stsc.code()), table.row_at(index));
                broken = true;
                break;
            };
            layout.runs.push(ChunkRun {
                first,
                samples,
                setup,
                pack,
            });
        }

        if !broken && (table.is_cut() || table.rows.is_empty()) {
            // The last row there is holds for one chunk at least.
            known = layout.runs.last().map_or(0, |run| run.first + 1);
            broken = true;
        }
        let listed = layout.chunks.len() as u64;
        if known > listed {
            let covered = layout.samples_in(listed);
            let at = bad_offset.unwrap_or(stco.atom.at);
            usable.limit(stco.code(), covered, at, bad_offset.is_some(), notes);
        } else if let Some(at) = bad_offset {
            // How many samples that costs can't be told.
            notes.fault(Error::new(at, ErrorKind::BadValue(stco.code())));
        }
        if broken {
            let covered = layout.samples_in(known);
            // Another table is to blame only if a sample needs what it lacks.
            let table = if usable.is_all(covered) {
                stsc.code()
            } else {
                fault.0
            };
            usable.limit(table, covered, fault.1, true, notes);
        }
        usable.surplus(stsc, layout.samples_in(cmp::min(known, listed)), notes);
        Ok(layout)
    }
}

impl Tables {
    /// Presentation shifts of samples that have none, however many there are.
    const UNSHIFTED: [(u32, i32); 1] = [(u32::MAX, 0)];

    pub(crate) const fn size(&self) -> SampleSize {
        match &self.sizes {
            _ if self.count == 0 => SampleSize::Unstated,
            Sizes::Fixed(size) => SampleSize::Fixed(*size),
            Sizes::Each(_) | Sizes::Small { .. } => SampleSize::Each,
        }
    }

    /// Reads the tables in `stbl`. `None` if one of them is of no use at all.
    pub(crate) fn read(
        stbl: &Field<'_>,
        parts: &Parts<'_>,
        entries: &[Entry],
        origin: u64,
        notes: &mut Notes,
    ) -> Option<Self> {
        let sizes = match (parts.get(Code::STSZ), parts.get(Code::STZ2)) {
            (Some(stsz), _) => Sizes::read(stsz).map(|sizes| (stsz, sizes)),
            (None, Some(stz2)) => Sizes::read_small(stz2).map(|sizes| (stz2, sizes)),
            (None, None) => Err(stbl.atom.error(ErrorKind::Missing(Code::STSZ))),
        };
        // Of two tables for one thing the second is not used.
        for (used, unused) in [(Code::STSZ, Code::STZ2), (Code::CO64, Code::STCO)] {
            let unused = parts.get(used).and(parts.get(unused));
            if let Some(unused) = unused {
                notes.fault(unused.atom.error(ErrorKind::Duplicate(unused.code())));
            }
        }
        let (table, (sizes, declared, present)) = notes.checked(sizes)?;
        let mut usable = Usable {
            declared,
            count: declared,
        };
        usable.limit(table.code(), present, table.atom.at, false, notes);

        let need = |code| {
            parts
                .get(code)
                .ok_or(stbl.atom.error(ErrorKind::Missing(code)))
        };
        if declared == 0 {
            // They are all in fragments, and the other tables are only there for form's sake. If
            // not, the times give it away.
            if let Some(stts) = parts.get(Code::STTS) {
                let durations = Self::durations(stts, &mut usable, notes);
                notes.checked(durations);
            }
            return Some(Self {
                count: 0,
                end: Some(0),
                durations: Vec::new(),
                shifts: Vec::new(),
                sizes,
                chunks: Vec::new(),
                runs: Vec::new(),
                sync: None,
            });
        }
        let durations = need(Code::STTS).and_then(|stts| Self::durations(stts, &mut usable, notes));
        let durations = notes.checked(durations)?;
        let stsc = notes.checked(need(Code::STSC))?;
        let stco = parts.get(Code::CO64).map_or_else(|| need(Code::STCO), Ok);
        let stco = notes.checked(stco)?;
        let layout = Layout::read([stsc, stco], entries, &sizes, origin, &mut usable, notes);
        let Layout { chunks, runs } = notes.checked(layout)?;

        let packed = runs.iter().any(|run| run.pack.is_some());
        let shifts = parts
            .get(Code::CTTS)
            .map(|ctts| Self::shifts(ctts, packed, &usable, notes));
        // Their absence means something, so a table that is there but can't be read is not absent.
        let shifts = match shifts {
            Some(shifts) => notes.checked(shifts).unwrap_or_default(),
            None if parts.lost_tables => Vec::new(),
            None => Self::UNSHIFTED.to_vec(),
        };
        let sync = parts
            .get(Code::STSS)
            .map(|stss| Self::sync(stss, declared, notes));
        let sync = match sync {
            Some(sync) => Some(notes.checked(sync).unwrap_or_default()),
            None => parts.lost_tables.then(Vec::new),
        };
        let count = usable.count;
        let ticks = Place::default().take(&durations, count);
        Some(Self {
            count,
            end: ticks.map(i64::unsigned_abs).filter(|_| count == declared),
            durations,
            shifts,
            sizes,
            chunks,
            runs,
            sync,
        })
    }

    /// Where the last byte of the samples ends. `None` if there are none.
    pub(crate) fn data_end(&self) -> Option<u64> {
        let mut walk = Walk::default();
        let mut last = None;
        while walk.sample < self.count {
            walk.open(self);
            let samples = cmp::min(walk.left, self.count - walk.sample);
            if samples > 0 {
                let size = match self.runs[walk.run].pack {
                    None => self.sizes.total(walk.sample, samples),
                    Some(pack) => pack.size(samples),
                };
                last = last.max(Some(walk.at + size));
            }
            walk.sample += samples;
        }
        last
    }

    /// When the samples decode and are presented.
    pub(crate) fn stretches(&self) -> impl Iterator<Item = Stretch> {
        let (mut duration, mut shift) = (Place::default(), Place::default());
        let (mut left, mut dts) = (self.count, 0);
        iter::from_fn(move || {
            let (lasting, value) = duration.rest(&self.durations).filter(|_| left > 0)?;
            let shifted = shift.rest(&self.shifts);
            let alike = shifted.map_or(lasting, |(alike, _)| cmp::min(alike, lasting));
            let samples = cmp::min(left, alike.into());
            let stretch = Stretch {
                samples,
                dts,
                duration: value,
                shift: shifted.map(|(_, shift)| shift),
            };
            let ticks = duration.take(&self.durations, samples);
            dts += ticks.expect("they were just counted");
            shift.take(&self.shifts, samples);
            left -= samples;
            Some(stretch)
        })
    }

    /// Reads `stts`.
    fn durations(
        stts: &Field<'_>,
        usable: &mut Usable,
        notes: &mut Notes,
    ) -> Result<Vec<(u32, u32)>, Error> {
        let table = stts.table::<8>(4)?;
        let mut durations = Vec::with_capacity(table.rows.len());
        let (mut covered, mut ticks) = (0, 0);
        let mut end = stts.atom.at;
        let mut broken = table.is_cut();
        for (index, row) in table.rows.iter().enumerate() {
            let [count, duration] = words(row);
            let after = u64::from(count) * u64::from(duration);
            let after = after.checked_add(ticks).filter(|&after| after <= LAST_TICK);
            let Some(after) = after else {
                end = table.row_at(index);
                broken = true;
                break;
            };
            ticks = after;
            covered += u64::from(count);
            if count > 0 {
                durations.push((count, duration));
            }
        }
        usable.limit(stts.code(), covered, end, broken, notes);
        usable.surplus(stts, covered, notes);
        Ok(durations)
    }

    /// Reads `ctts`. `packed` says that samples are put together in packets, whose first alone has
    /// a time, so none can be shifted.
    fn shifts(
        ctts: &Field<'_>,
        packed: bool,
        usable: &Usable,
        notes: &mut Notes,
    ) -> Result<Vec<(u32, i32)>, Error> {
        // Version 0 is meant to be unsigned, but files with negative numbers in it are common, and
        // none has offsets that large.
        let table = ctts.table::<8>(4)?;
        if table.rows.is_empty() && !table.is_cut() {
            return Ok(Self::UNSHIFTED.to_vec());
        }
        let shifts = table.rows.iter().map(|row| {
            let [count, shift] = words(row);
            (count, shift.cast_signed())
        });
        let shifts: Vec<_> = shifts.filter(|&(count, _)| count > 0).collect();
        if packed && shifts.iter().any(|&(_, shift)| shift != 0) {
            return Err(ctts.bad());
        }
        let covered = shifts.iter().map(|&(count, _)| u64::from(count)).sum();
        if table.is_cut() || !usable.is_all(covered) {
            notes.fault(ctts.bad());
        }
        usable.surplus(ctts, covered, notes);
        Ok(shifts)
    }

    /// Reads `stss`. A number that can't be right is left out, and the first such is reported.
    fn sync(stss: &Field<'_>, declared: u64, notes: &mut Notes) -> Result<Vec<u32>, Error> {
        let table = stss.table::<4>(4)?;
        let mut sync = Vec::with_capacity(table.rows.len());
        let mut fault = table.is_cut().then_some(stss.atom.at);
        for (index, row) in table.rows.iter().enumerate() {
            let number = u32::from_be_bytes(*row);
            let last = sync.last().copied().unwrap_or(0);
            if number > last && u64::from(number) <= declared {
                sync.push(number);
            } else {
                fault = fault.or(Some(table.row_at(index)));
            }
        }
        if let Some(at) = fault {
            notes.fault(Error::new(at, ErrorKind::BadValue(stss.code())));
        }
        Ok(sync)
    }
}

/// A place in a list of how many samples in a row have which value. Every row of it has some.
#[derive(Clone, Copy, Debug, Default)]
struct Place {
    row: usize,

    /// How many of that row's samples have been passed.
    used: u32,
}

impl Place {
    /// Passes the next `count` samples. Returns the sum of their values, or `None` if the list ends
    /// before they do.
    fn take<T: Copy + Into<i64>>(&mut self, rows: &[(u32, T)], mut count: u64) -> Option<i64> {
        let mut sum = 0;
        while let Some(&(alike, value)) = rows.get(self.row).filter(|_| count > 0) {
            let left = alike - self.used;
            let taken = u32::try_from(count).map_or(left, |count| cmp::min(count, left));
            sum += i64::from(taken) * value.into();
            count -= u64::from(taken);
            self.used += taken;
            if self.used == alike {
                self.row += 1;
                self.used = 0;
            }
        }
        (count == 0).then_some(sum)
    }

    /// The value of the next sample, and how many in a row the list gives it to. `None` at its end.
    fn rest<T: Copy>(&self, rows: &[(u32, T)]) -> Option<(u32, T)> {
        let &(alike, value) = rows.get(self.row)?;
        Some((alike - self.used, value))
    }

    /// How many of the next `most` samples have the same value.
    fn alike<T: Copy + PartialEq>(&self, rows: &[(u32, T)], most: u64) -> u64 {
        let value = rows.get(self.row).map(|&(_, value)| value);
        let rows = rows.iter().skip(self.row);
        let same = rows.take_while(|&&(_, other)| Some(other) == value);
        let mut covered = 0;
        for &(count, _) in same {
            covered += u64::from(count);
            if covered - u64::from(self.used) >= most {
                return most;
            }
        }
        covered - u64::from(self.used)
    }
}

/// A walk through [`Tables`], a packet at a time.
#[derive(Clone, Debug, Default)]
pub(crate) struct Walk {
    /// The next sample, from 0.
    sample: u64,

    dts: i64,

    duration: Place,

    shift: Place,

    /// Place in the list of samples that decoding can start at.
    sync: usize,

    /// Place in the list of chunk runs.
    run: usize,

    /// The next chunk to open.
    chunk: usize,

    /// Samples left in the open one.
    left: u64,

    /// Where the next sample's bytes are.
    at: u64,
}

impl Walk {
    /// Opens the next chunk.
    fn open(&mut self, tables: &Tables) {
        let next = tables.runs.get(self.run + 1);
        if next.is_some_and(|next| next.first <= self.chunk as u64) {
            self.run += 1;
        }
        self.left = tables.runs[self.run].samples.into();
        self.at = tables.chunks[self.chunk];
        self.chunk += 1;
    }

    /// Whether decoding can start at the next sample.
    fn is_key(&mut self, tables: &Tables) -> bool {
        let Some(sync) = &tables.sync else {
            return true;
        };
        let number = self.sample + 1;
        while sync
            .get(self.sync)
            .is_some_and(|&key| u64::from(key) < number)
        {
            self.sync += 1;
        }
        sync.get(self.sync)
            .is_some_and(|&key| u64::from(key) == number)
    }

    pub(crate) fn next(&mut self, tables: &Tables, track: u32) -> Option<Packet> {
        let rest = tables
            .count
            .checked_sub(self.sample)
            .filter(|&rest| rest > 0)?;
        while self.left == 0 {
            self.open(tables);
        }
        let run = tables.runs[self.run];
        let (count, size) = match run.pack {
            None => (1, tables.sizes.get(self.sample).into()),
            Some(pack) => {
                let mut count = cmp::min(pack.limit(), cmp::min(self.left, rest));
                // A packet states one duration, which has to be right for each of its samples.
                if pack.samples == 1 {
                    count = self.duration.alike(&tables.durations, count);
                }
                (count, pack.size(count))
            }
        };
        let payload = Payload::contiguous(self.at, size).expect("sizes were checked when read");
        let mut packet = Packet::new(track, payload);
        packet.setup = run.setup;
        packet.key = self.is_key(tables);
        packet.dts = Some(self.dts);
        let shift = self.shift.take(&tables.shifts, count);
        packet.pts = shift.map(|shift| self.dts + shift);
        let duration = self.duration.take(&tables.durations, count);
        let duration = duration.expect("samples without one were left out");
        packet.duration = Some(duration.unsigned_abs());

        self.dts += duration;
        self.sample += count;
        self.left -= count;
        self.at += size;
        Some(packet)
    }
}
