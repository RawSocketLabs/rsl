//! Fragments: samples described after `moov`, a stretch at a time.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::cmp;
use core::mem;
use core::ops::BitAnd;
use core::slice;

use media_types::{Packet, Payload};

use crate::entry::{Pack, Shape};
use crate::field::{Field, Notes, words};
use crate::layout::{Defaults, FragmentHeader, RunHeader, TimedWord};
use crate::tables::{LAST_BYTE, LAST_TICK};
use crate::{Atom, Code, Error, ErrorKind, Samples, Stretch, Track};

/// The tracks that fragments may add to, by their ID.
#[derive(Debug, Default)]
pub(crate) struct Tracks {
    pub(crate) known: BTreeMap<u32, Known>,

    /// How many times damage may have hidden samples of any track. Counting it here takes as long for
    /// one track as for thousands, and a file can be damaged all over.
    losses: u64,
}

impl Tracks {
    /// Forgets when the next samples decode, after damage that may hide some of any track.
    pub(crate) const fn lose_time(&mut self) {
        self.losses += 1;
    }
}

/// What fragments need to know about their track.
#[derive(Debug)]
pub(crate) struct Known {
    index: u32,

    /// For each of its entries, how to pack samples, or `None` if they are in another file.
    setups: Vec<Option<Shape>>,

    /// Values that its fragments may leave out, from `trex`.
    pub(crate) defaults: Option<Defaults>,

    /// When its next sample decodes. `None` if some had to be left out.
    next: Option<u64>,

    /// What [`Tracks::losses`] was when `next` was set. If there were more since, `next` may be wrong.
    losses: u64,
}

impl Known {
    /// `end` is when the last sample that `moov` describes ends.
    pub(crate) fn new(track: &Track, end: Option<u64>) -> Self {
        let setups = track.entries.iter();
        let setups = setups.map(|entry| (!entry.external).then_some(entry.shape));
        Self {
            index: track.index,
            setups: setups.collect(),
            defaults: None,
            next: end,
            losses: 0,
        }
    }
}

/// Samples stored one after another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    setup: u32,

    /// When the first decodes.
    start: u64,

    /// Where its bytes are.
    at: u64,

    rows: Rows,
}

/// What a run says of its samples.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Rows {
    /// The same for all of them. The first alone may differ in whether decoding can start there.
    Same {
        count: u32,
        row: Row,
        first_key: bool,
        pack: Option<Pack>,
    },

    Each(Vec<Row>),
}

/// What a run says of one sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Row {
    duration: u32,
    size: u32,
    shift: i32,
    key: bool,
}

impl Run {
    pub(crate) fn sample_count(&self) -> u64 {
        match &self.rows {
            Rows::Same { count, .. } => (*count).into(),
            Rows::Each(rows) => rows.len() as u64,
        }
    }

    pub(crate) fn stretches(&self) -> impl Iterator<Item = Stretch> {
        let (rows, samples) = match &self.rows {
            Rows::Same { count, row, .. } => (slice::from_ref(row), *count),
            Rows::Each(rows) => (&rows[..], 1),
        };
        let samples = u64::from(samples);
        let mut dts = self.start;
        let rows = rows.iter().filter(move |_| samples > 0);
        rows.map(move |row| {
            let stretch = Stretch {
                samples,
                dts: dts.cast_signed(),
                duration: row.duration,
                shift: Some(row.shift),
            };
            dts += samples * u64::from(row.duration);
            stretch
        })
    }

    /// Where its bytes end.
    pub(crate) fn data_end(&self) -> u64 {
        let (_, bytes) = self.extent();
        self.at + bytes
    }

    /// How long all its samples last, and how many bytes they take.
    fn extent(&self) -> (u64, u64) {
        match &self.rows {
            Rows::Same {
                count, row, pack, ..
            } => {
                let count = u64::from(*count);
                let bytes =
                    pack.map_or_else(|| count * u64::from(row.size), |pack| pack.size(count));
                (count * u64::from(row.duration), bytes)
            }
            Rows::Each(rows) => {
                let duration = rows.iter().map(|row| u64::from(row.duration)).sum();
                (duration, rows.iter().map(|row| u64::from(row.size)).sum())
            }
        }
    }
}

/// Values for samples whose run leaves them out.
#[derive(Clone, Copy)]
struct Fallback {
    duration: Option<u32>,
    size: Option<u32>,
    flags: Option<u32>,
}

/// A `traf` as it is being read.
struct Fragment {
    header: FragmentHeader,

    /// What offsets in its runs count from.
    base: u64,

    /// Where the last run's data ends.
    end: u64,

    /// When the next sample decodes.
    next: u64,

    runs: Vec<Run>,

    /// How many samples those have.
    count: u64,
}

/// Everything a `moof` describes.
pub(crate) struct Fragments<'a> {
    pub(crate) moof: &'a Field<'a>,

    /// Where the file starts, which offsets from its start count from.
    pub(crate) origin: u64,

    /// Where the data of the `traf` before ends, which is where the next one's starts if nothing
    /// says otherwise. `None` if that is not known.
    pub(crate) end: Option<u64>,
}

/// What a `traf` holds.
struct Parts<'a> {
    tfhd: Option<Field<'a>>,

    tfdt: Option<Field<'a>>,

    truns: Vec<Field<'a>>,

    /// Atoms that this crate does not interpret.
    other: Vec<Atom>,

    /// A sample encryption box or group in this fragment.
    sample_encryption: bool,

    /// Whether that is all of it. If not, there may be more samples.
    whole: bool,
}

impl<'a> Parts<'a> {
    fn gather(traf: &Field<'a>, notes: &mut Notes) -> Self {
        let mut parts = Self {
            tfhd: None,
            tfdt: None,
            truns: Vec::new(),
            other: Vec::new(),
            sample_encryption: false,
            whole: true,
        };
        for child in traf.children() {
            let Some(child) = notes.checked(child) else {
                parts.whole = false;
                break;
            };
            let slot = match child.code() {
                Code::TFHD => &mut parts.tfhd,
                Code::TFDT => &mut parts.tfdt,
                Code::TRUN => {
                    notes.list(&mut parts.truns, child);
                    continue;
                }
                _ => {
                    parts.sample_encryption |= child.signals_encryption();
                    notes.list(&mut parts.other, child.atom);
                    continue;
                }
            };
            if slot.is_some() {
                notes.fault(child.atom.error(ErrorKind::Duplicate(child.code())));
            } else {
                *slot = Some(child);
            }
        }
        parts
    }
}

impl Fragments<'_> {
    /// Reads the next `traf`.
    ///
    /// Whatever can't be used is noted, and ends the samples there: those after a gap would have
    /// the wrong times and places.
    pub(crate) fn read(
        &mut self,
        traf: &Field<'_>,
        tracks: &mut Tracks,
        notes: &mut Notes,
    ) -> Result<Samples, Error> {
        let mut parts = Parts::gather(traf, notes);
        let other = mem::take(&mut parts.other);
        match self.runs(traf, &parts, tracks, notes) {
            Ok((track, runs)) => Ok(Samples::runs(
                track,
                traf.atom.clone(),
                other,
                runs,
                parts.sample_encryption,
            )),
            Err(fault) => {
                for atom in other {
                    notes.other(atom);
                }
                Err(fault)
            }
        }
    }

    /// Reads the runs in a `traf`. Also gives the index of their track.
    fn runs(
        &mut self,
        traf: &Field<'_>,
        parts: &Parts<'_>,
        tracks: &mut Tracks,
        notes: &mut Notes,
    ) -> Result<(u32, Vec<Run>), Error> {
        // Until this one has been read, nobody knows where the next one's data is.
        let end = self.end.take();
        let missing = |code| traf.atom.error(ErrorKind::Missing(code));
        let tfhd = parts.tfhd.as_ref().ok_or(missing(Code::TFHD));
        let header = tfhd.and_then(|tfhd| Ok((tfhd, tfhd.layout(FragmentHeader::decode_prefix)?)));
        let (tfhd, header) = header.inspect_err(|_| tracks.lose_time())?;
        let unknown = traf.atom.error(ErrorKind::UnknownTrack(header.track));
        let known = tracks.known.get_mut(&header.track).ok_or(unknown)?;

        // The same goes for when the track's next sample decodes.
        let next = known.next.take();
        let next = next.filter(|_| known.losses == tracks.losses);
        let start = parts.tfdt.as_ref().map(|tfdt| {
            let word = tfdt.layout(TimedWord::decode_prefix)?;
            let start = word.time.ticks();
            (start <= LAST_TICK).then_some(start).ok_or(tfdt.bad())
        });
        let next = start.unwrap_or_else(|| next.ok_or(missing(Code::TFDT)))?;

        let from_moof = header.flags.bitand(0x2_0000) != 0;
        let base = match header.base {
            Some(stored) => {
                let base = stored.checked_add(self.origin);
                base.filter(|&base| base <= LAST_BYTE).ok_or(tfhd.bad())?
            }
            None if from_moof => self.moof.atom.at,
            None => end.ok_or(tfhd.atom.error(ErrorKind::Samples {
                table: Code::TFHD,
                from: 0,
            }))?,
        };
        let mut fragment = Fragment {
            header,
            base,
            end: base,
            next,
            runs: Vec::new(),
            count: 0,
        };
        let mut whole = parts.whole;
        for trun in &parts.truns {
            let read = notes.checked(fragment.run(trun, known));
            if read.is_none() {
                whole = false;
                break;
            }
        }
        if whole {
            self.end = Some(fragment.end);
            // Without samples it can stand for a gap of one sample's length.
            let gap = header.flags.bitand(0x1_0000) != 0 && parts.truns.is_empty();
            let length = if gap {
                let unknown = fragment.unusable(traf, Code::TREX);
                let length = fragment.fallback(known).duration.ok_or(unknown);
                notes.checked(length)
            } else {
                Some(0)
            };
            let next = length.map(|length| fragment.next + u64::from(length));
            known.next = next.filter(|&next| next <= LAST_TICK);
            known.losses = tracks.losses;
        }
        Ok((known.index, fragment.runs))
    }
}

impl Fragment {
    /// Bit of a sample's flags that says decoding can't start there.
    const NOT_SYNC: u32 = 0x1_0000;

    /// What applies to samples whose run does not say: `tfhd`, and failing that `trex`.
    fn fallback(&self, known: &Known) -> Fallback {
        let defaults = known.defaults.as_ref();
        let header = &self.header;
        Fallback {
            duration: header.duration.or(defaults.map(|trex| trex.duration)),
            size: header.size.or(defaults.map(|trex| trex.size)),
            flags: header.sample_flags.or(defaults.map(|trex| trex.flags)),
        }
    }

    /// The error for samples from here on, which `table` spoils.
    const fn unusable(&self, field: &Field<'_>, table: Code) -> Error {
        let from = self.count;
        field.atom.error(ErrorKind::Samples { table, from })
    }

    /// Reads a `trun`.
    fn run(&mut self, trun: &Field<'_>, known: &Known) -> Result<(), Error> {
        let spoiled = self.unusable(trun, Code::TRUN);
        let missing = self.unusable(trun, Code::TREX);
        let read = RunHeader::decode_prefix(trun.bytes);
        let (header, length) = read.map_err(|_| spoiled.clone())?;
        let at = match header.offset {
            None => Some(self.end),
            Some(offset) => self.base.checked_add_signed(offset.cast_signed().into()),
        };
        let at = at.filter(|&at| at <= LAST_BYTE).ok_or(spoiled.clone())?;
        if header.count == 0 {
            self.end = at;
            return Ok(());
        }
        let default = known.defaults.as_ref().map(|trex| (trex.entry, Code::TREX));
        let entry = self.header.entry.map(|entry| (entry, Code::TFHD));
        let (entry, source) = entry.or(default).ok_or(missing)?;
        let setup = entry.checked_sub(1);
        let shape = setup.and_then(|setup| known.setups.get(setup as usize));
        let shape = shape.ok_or(self.unusable(trun, source))?;
        let shape = shape.ok_or(self.unusable(trun, Code::DREF))?;
        let rows = self.rows(&header, &trun.bytes[length..], shape, known);
        let run = Run {
            setup: setup.unwrap_or_default(),
            start: self.next,
            at,
            rows: rows.map_err(|table| self.unusable(trun, table))?,
        };
        let (duration, size) = run.extent();
        let next = self.next.checked_add(duration);
        let next = next.filter(|&next| next <= LAST_TICK);
        let end = at.checked_add(size).filter(|&end| end <= LAST_BYTE);
        let (Some(next), Some(end)) = (next, end) else {
            return Err(spoiled);
        };
        self.next = next;
        self.end = end;
        self.count += run.sample_count();
        self.runs.push(run);
        Ok(())
    }

    /// Reads the rows after a run's header, or says which atom lacks what they need.
    fn rows(
        &self,
        header: &RunHeader,
        bytes: &[u8],
        shape: Shape,
        known: &Known,
    ) -> Result<Rows, Code> {
        let stored = [0x100, 0x200, 0x400, 0x800].map(|bit| header.flags.bitand(bit) != 0);
        let [has_duration, has_size, has_flags, has_shift] = stored;
        let fallback = self.fallback(known);
        // A value that every row has needs no default.
        let or_missing = |stored: bool, value: Option<u32>| match value {
            None if !stored => Err(Code::TREX),
            value => Ok(value.unwrap_or(0)),
        };
        let duration = or_missing(has_duration, fallback.duration)?;
        let size = or_missing(has_size, fallback.size)?;
        let only_first = header.count == 1 && header.first_flags.is_some();
        let flags = or_missing(has_flags || only_first, fallback.flags)?;
        let is_key = |flags: u32| flags.bitand(Self::NOT_SYNC) == 0;

        // A size of its own is what it says. For the rest the same goes as in `moov`.
        if !has_size && shape.is_unclear(size) {
            return Err(Code::STSD);
        }
        let pack = shape.pack(size).filter(|_| !has_size);

        let width = 4 * stored.iter().filter(|&&stored| stored).count();
        if width == 0 {
            let row = Row {
                duration,
                size,
                shift: 0,
                key: is_key(flags),
            };
            return Ok(Rows::Same {
                count: header.count,
                row,
                first_key: header.first_flags.map_or(row.key, is_key),
                pack,
            });
        }
        let size = match pack {
            None => size,
            Some(Pack {
                samples: 1, bytes, ..
            }) => bytes,
            // Its samples have no bytes of their own.
            Some(_) => return Err(Code::STSD),
        };
        let length = (header.count as usize).checked_mul(width);
        let rows = length.and_then(|length| bytes.get(..length));
        let mut rows: Vec<_> = rows
            .ok_or(Code::TRUN)?
            .chunks_exact(width)
            .map(|row| {
                let [a, b, c, d] = words(row);
                let mut values = [a, b, c, d].into_iter();
                let mut value = |stored: bool, default: u32| {
                    let next = if stored { values.next() } else { None };
                    next.unwrap_or(default)
                };
                Row {
                    duration: value(has_duration, duration),
                    size: value(has_size, size),
                    key: is_key(value(has_flags, flags)),
                    shift: value(has_shift, 0).cast_signed(),
                }
            })
            .collect();
        if let (Some(first), Some(flags)) = (rows.first_mut(), header.first_flags) {
            first.key = is_key(flags);
        }
        Ok(Rows::Each(rows))
    }
}

/// A walk through runs, a packet at a time.
#[derive(Clone, Debug, Default)]
pub(crate) struct RunWalk {
    /// Place in the list of runs.
    run: usize,

    /// Samples of that run already passed.
    sample: u32,

    /// How long those last.
    ticks: u64,

    /// Bytes they take.
    bytes: u64,
}

impl RunWalk {
    pub(crate) fn next(&mut self, runs: &[Run], track: u32) -> Option<Packet> {
        let run = runs.get(self.run)?;
        let (row, count, size, left) = match &run.rows {
            Rows::Each(rows) => {
                let row = rows[self.sample as usize];
                let left = rows.len() - self.sample as usize;
                (row, 1, row.size.into(), left as u64)
            }
            Rows::Same {
                count,
                row,
                first_key,
                pack,
            } => {
                let left = u64::from(count - self.sample);
                let mut row = *row;
                if self.sample == 0 {
                    row.key = *first_key;
                }
                let (count, size) = match pack {
                    None => (1, row.size.into()),
                    Some(pack) => {
                        let count = cmp::min(pack.limit(), left);
                        (count, pack.size(count))
                    }
                };
                (row, count, size, left)
            }
        };
        let at = run.at + self.bytes;
        let payload = Payload::contiguous(at, size).expect("sizes were checked when read");
        let duration = count * u64::from(row.duration);
        let dts = (run.start + self.ticks).cast_signed();
        let mut packet = Packet::new(track, payload);
        packet.setup = run.setup;
        packet.dts = Some(dts);
        packet.pts = Some(dts + i64::from(row.shift));
        packet.duration = Some(duration);
        packet.key = row.key;

        self.ticks += duration;
        self.bytes += size;
        self.sample += u32::try_from(count).expect("no more than a run has");
        if count == left {
            *self = Self {
                run: self.run + 1,
                ..Self::default()
            };
        }
        Some(packet)
    }
}
