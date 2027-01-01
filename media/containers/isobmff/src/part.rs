//! What a track needs besides its tables if its samples go into fragments.

use alloc::collections::BTreeSet;
use alloc::vec::Vec;
use core::mem;

use crate::encode::Atoms;
use crate::field::words;
use crate::moof::Start;
use crate::preface::{Kept, TrackPreface};
use crate::timeline::Place;
use crate::{Atom, Code, WriteError};

/// A track's part of the fragment that is open, and what holds for all of them.
#[derive(Debug)]
pub(crate) struct Part {
    /// What its edits say of where it is in time.
    edited: Place,

    /// Where it is. It can change until a fragment that has some of it ends.
    pub(crate) place: Place,

    /// Whether one has.
    is_settled: bool,

    /// Latest presentation end except for the last sample, whose
    /// duration can still change. Keep room for a signed correction.
    settled_end: i128,

    /// Presentation end of the last sample in decode order.
    last_end: i128,

    /// Furthest presentation end in any fragment already written.
    closed_end: i128,

    /// Groups that all its samples are in.
    groups: Vec<Group>,

    /// Atoms of the source that say something of samples by their number.
    pub(crate) left_out: Vec<Atom>,

    pub(crate) open: Open,
}

/// The samples of a track in one fragment.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Open {
    /// The entry that all of them have.
    pub(crate) setup: u32,

    /// Size of their data.
    pub(crate) stored: u64,

    /// When the first one decodes, in packet time.
    pub(crate) dts: i64,

    /// When that one is shown.
    pts: i64,

    /// Whether decoding can start with it.
    key: bool,

    /// When the earliest is shown.
    earliest: i64,

    /// How many there are.
    pub(crate) count: u32,
}

impl Open {
    /// Adds `count` samples, the first of which decodes at `dts` and is shown from `pts` on.
    pub(crate) fn add(&mut self, count: u32, [dts, pts]: [i64; 2], key: bool) {
        if self.count == 0 {
            (self.dts, self.pts, self.key) = (dts, pts, key);
            self.earliest = pts;
        }
        self.earliest = self.earliest.min(pts);
        self.count += count;
    }
}

/// A group that all samples of a track are in.
#[derive(Debug)]
struct Group {
    /// What `sbgp` starts with: its version, what kind of group it is, and in version 1 a number that goes
    /// with that.
    head: Vec<u8>,

    /// Which of the descriptions in `sgpd` applies, counted from 1.
    index: u32,
}

impl Group {
    /// From an `sbgp` that says the same of all `count` samples.
    fn read(sbgp: &[u8], count: u64) -> Option<Self> {
        let version = *sbgp.first()?;
        let (head, rest) = sbgp.split_at_checked(if version == 1 { 12 } else { 8 })?;
        // Larger numbers would mean descriptions that a fragment has itself.
        let [1, alike, index @ 1..=0xFFFF] = words::<3>(rest) else {
            return None;
        };
        (version <= 1 && rest.len() == 12 && u64::from(alike) == count).then(|| Self {
            head: head.to_vec(),
            index,
        })
    }

    /// What kind of group it is.
    fn kind(&self) -> &[u8] {
        &self.head[4..8]
    }
}

impl Part {
    /// Takes out of `preface` what can't be said of samples in fragments.
    pub(crate) fn new(preface: &mut TrackPreface) -> Result<Self, WriteError> {
        let source = preface.source.take().filter(|_| !preface.goes_on);
        let count = source.map_or(0, |samples| samples.sample_count());
        let groups = preface.in_stbl.iter();
        let groups = groups.filter(|kept| kept.atom.code == Code::SBGP && count > 0);
        let mut groups: Vec<_> = groups
            .filter_map(|kept| Group::read(&kept.body, count))
            .collect();
        let used: BTreeSet<_> = groups.iter().map(Group::kind).collect();
        let describes = |kept: &Kept| {
            let kind = kept.body.get(4..8);
            kept.atom.code == Code::SGPD && kind.is_some_and(|kind| used.contains(kind))
        };
        let is_said = |kept: &Kept| {
            kept.atom.code == Code::SBGP && Group::read(&kept.body, count).is_some() && count > 0
        };
        let in_stbl = mem::take(&mut preface.in_stbl);
        let (in_stbl, rest): (Vec<_>, Vec<_>) = in_stbl.into_iter().partition(describes);
        let left_out = rest.into_iter().filter(|kept| !is_said(kept));
        let left_out = left_out.map(|kept| kept.atom).collect();
        preface.in_stbl = in_stbl;
        if preface.preroll > 0 {
            groups.push(Group {
                head: [&[0; 4], &b"roll"[..]].concat(),
                index: 1,
            });
        }
        let edited = Place::new(&preface.edits, preface.clock)?;
        Ok(Self {
            place: edited.clone(),
            edited,
            is_settled: false,
            settled_end: i128::from(i64::MIN),
            last_end: i128::from(i64::MIN),
            closed_end: i128::from(i64::MIN),
            groups,
            left_out,
            open: Open::default(),
        })
    }

    /// Where the track is if one more packet is shown from `pts` on. `begun` is when the first one decodes, and
    /// from when on the earliest so far is shown.
    pub(crate) fn placed(&self, begun: Option<(i64, i64)>, dts: i64, pts: i64) -> Option<Place> {
        match begun {
            None => self.edited.begun(dts, pts),
            Some((first, earliest)) if pts < earliest && !self.is_settled => {
                self.edited.begun(first, pts)
            }
            Some(_) => Some(self.place.clone()),
        }
    }

    /// The preceding sample now has its final duration. Reordered
    /// pictures can make it outlast the sample we are adding.
    pub(crate) fn record(&mut self, end: i128, change: i64) {
        self.settled_end = self.settled_end.max(self.last_end + i128::from(change));
        self.last_end = end;
    }

    /// Latest presentation end of the samples as written in `trun`.
    pub(crate) fn end(&self) -> Result<i64, WriteError> {
        i64::try_from(self.settled_end.max(self.last_end)).map_err(|_| WriteError::TimeRange)
    }

    /// Ends its part of a fragment.
    pub(crate) fn close(&mut self) {
        self.is_settled |= self.open.count > 0;
        self.closed_end = self.settled_end.max(self.last_end);
        self.open = Open::default();
    }

    /// How the track goes on in the open fragment, if it does.
    pub(crate) fn start(&self) -> Option<Start> {
        let open = &self.open;
        (open.count > 0).then(|| Start {
            at: self.place.shown(open.earliest),
            key: open.key,
            leads: open.pts == open.earliest,
            overlaps: i128::from(open.earliest) < self.closed_end,
        })
    }

    /// Writes which groups the open fragment's samples are in.
    pub(crate) fn write_groups(&self, out: &mut Atoms) {
        for group in &self.groups {
            let sbgp = out.open(Code::SBGP);
            out.raw(&group.head);
            out.words(&[1, self.open.count, group.index]);
            out.close(sbgp);
        }
    }
}
