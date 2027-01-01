//! Samples that one atom describes, and the packets they make.

use alloc::borrow::Cow;
use alloc::vec::Vec;

use media_types::Packet;

use crate::Atom;
use crate::fragment::{Run, RunWalk};
use crate::tables::{SampleSize, Tables, Walk};

/// Samples of one track, described in one place: all those in `moov`, or a fragment's.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Samples {
    /// Index of the track they belong to.
    pub track: u32,

    /// The atom that describes them: `stbl` or `traf`.
    pub atom: Atom,

    /// Atoms in a `traf` that this crate does not interpret, such as what decryption needs. Those
    /// in `stbl` are with the [`Track`](crate::Track).
    pub other: Vec<Atom>,

    /// Whether this table or fragment contains a `senc` box or a `seig`
    /// sample group. Individual samples may still be clear. Check the
    /// track and sample entries too, even when this is false.
    pub sample_encryption: bool,

    source: Source,
}

/// Samples in a row that last equally long and are presented equally long after they decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stretch {
    /// How many there are, at least one.
    pub samples: u64,

    /// When the first decodes, on the clock of the track. The others follow one after another.
    pub dts: i64,

    /// How long each lasts.
    pub duration: u32,

    /// How long after decoding each is presented. `None` if a damaged table leaves that open.
    pub shift: Option<i32>,
}

/// Where samples are described.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Source {
    Tables(Tables),
    Runs(Vec<Run>),
}

impl Samples {
    pub(crate) const fn tables(
        track: u32,
        stbl: Atom,
        tables: Tables,
        sample_encryption: bool,
    ) -> Self {
        Self {
            track,
            atom: stbl,
            other: Vec::new(),
            sample_encryption,
            source: Source::Tables(tables),
        }
    }

    pub(crate) const fn runs(
        track: u32,
        traf: Atom,
        other: Vec<Atom>,
        runs: Vec<Run>,
        sample_encryption: bool,
    ) -> Self {
        Self {
            track,
            atom: traf,
            other,
            sample_encryption,
            source: Source::Runs(runs),
        }
    }

    /// When a sample after those in `moov` would decode, if none of them had to be left out.
    pub(crate) const fn end(&self) -> Option<u64> {
        match &self.source {
            Source::Tables(tables) => tables.end,
            Source::Runs(_) => None,
        }
    }

    /// What the file says of how large they are.
    pub(crate) const fn size(&self) -> SampleSize {
        match &self.source {
            Source::Tables(tables) => tables.size(),
            Source::Runs(_) => SampleSize::Unstated,
        }
    }

    /// How many samples there are. For uncompressed sound that is audio frames, and a packet has
    /// many.
    #[must_use]
    pub fn sample_count(&self) -> u64 {
        match &self.source {
            Source::Tables(tables) => tables.count,
            Source::Runs(runs) => runs.iter().map(Run::sample_count).sum(),
        }
    }

    /// When they decode and are presented, in decode order. It takes as long as the file's tables are, and
    /// not as there are samples: a few bytes can stand for billions. The next stretch may be alike.
    pub fn stretches(&self) -> impl Iterator<Item = Stretch> {
        let (tables, runs) = match &self.source {
            Source::Tables(tables) => (Some(tables), &[][..]),
            Source::Runs(runs) => (None, &runs[..]),
        };
        let tables = tables.into_iter().flat_map(Tables::stretches);
        tables.chain(runs.iter().flat_map(Run::stretches))
    }

    /// Offset at which the last of their bytes ends, which is where they are all there. `None` if there are no
    /// samples. It takes as long as the file's tables are, as for [`stretches`](Self::stretches).
    #[must_use]
    pub fn data_end(&self) -> Option<u64> {
        match &self.source {
            Source::Tables(tables) => tables.data_end(),
            Source::Runs(runs) => runs.iter().map(Run::data_end).max(),
        }
    }

    /// Their packets in decode order. Each is worked out as it is asked for, so a long film costs
    /// no more memory than its tables.
    ///
    /// Whether a packet's bytes are within the file is not checked.
    #[must_use]
    pub fn packets(&self) -> Packets<'_> {
        Packets::new(Cow::Borrowed(self))
    }

    /// The same, for keeping after `self` is gone.
    #[must_use]
    pub fn into_packets(self) -> Packets<'static> {
        Packets::new(Cow::Owned(self))
    }
}

/// The packets of some [`Samples`].
#[derive(Clone, Debug)]
pub struct Packets<'a> {
    samples: Cow<'a, Samples>,
    place: Place,
}

/// How far [`Packets`] has come.
#[derive(Clone, Debug)]
enum Place {
    Tables(Walk),
    Runs(RunWalk),
}

impl<'a> Packets<'a> {
    fn new(samples: Cow<'a, Samples>) -> Self {
        let place = match samples.source {
            Source::Tables(_) => Place::Tables(Walk::default()),
            Source::Runs(_) => Place::Runs(RunWalk::default()),
        };
        Self { samples, place }
    }
}

impl Iterator for Packets<'_> {
    type Item = Packet;

    fn next(&mut self) -> Option<Packet> {
        let track = self.samples.track;
        match (&self.samples.source, &mut self.place) {
            (Source::Tables(tables), Place::Tables(walk)) => walk.next(tables, track),
            (Source::Runs(runs), Place::Runs(walk)) => walk.next(runs, track),
            _ => unreachable!("the place is made to match"),
        }
    }
}
