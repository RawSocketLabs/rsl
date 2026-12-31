//! What a reader came across besides what it was looking for.

use std::collections::BTreeMap;

use media_isobmff::Atom;
use media_matroska::{Element, Id};

use crate::{Caveat, MpegTsFault, OggFault};

/// How much of a file was read.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Coverage {
    /// All of it but the frames themselves.
    Whole,

    /// A prefix of the file, for instance through the first set of transport stream maps.
    UpTo {
        /// Offset of the first byte that was not read.
        at: u64,
    },

    /// Everything up to this fault, past which the file can't be followed.
    Stopped(Fault),
}

/// Something worth knowing about a file.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Note {
    /// Something is damaged. Only what it names was left out.
    Damaged(Fault),

    /// The file ends before it says it does, or before the last of the frames that it lists. If it ends inside of
    /// something, [`Coverage::Stopped`] may say so instead.
    CutShort {
        /// How many bytes are missing.
        missing: u64,
    },

    /// The file has these, and this crate does not read them.
    ///
    /// Not mentioned are those that only help to find other things, such as an index, and those inside
    /// something that was read, such as a track or a fragment: that lists them as `other`, in
    /// [`Stored`](crate::Stored).
    NotRead {
        /// What the container calls them, such as `udta` or `Tags`.
        name: String,

        /// Offset of the first.
        at: u64,

        /// How many there are.
        count: u64,
    },

    /// An MPEG transport stream was only inspected in part. Some programs in
    /// the directory have no map in that prefix.
    MissingProgramMaps {
        /// Number of bytes inspected, through the last complete packet.
        searched: u64,

        /// Number of listed programs still without maps.
        count: u64,
    },

    /// More files follow the first in this one, as Ogg allows. Nothing of them is read, and how long the first lasts is
    /// not known.
    MoreFiles,

    /// A track of an Ogg file does not say that it ends where it does. So it is if a recording or download was cut off,
    /// or if the last page is damaged. Some programs never say it.
    NoEnd {
        /// The track.
        track: u32,
    },

    /// It is an image that some programs show with an animation, which is not read. The image is what all others show.
    Animation,

    /// More bytes follow the end of the file proper.
    Trailing {
        /// Offset of the first.
        at: u64,
    },

    /// There is more that is damaged or was not read than is kept.
    More {
        /// How many things are left out here.
        count: u64,
    },
}

impl Note {
    /// What it means for a new file that has none of this, unless that is said in another way.
    pub(crate) fn lost(self) -> Option<Caveat> {
        match self {
            Self::NotRead { name, count, .. } => Some(Caveat::NotCopied { name, count }),
            Self::More { count } => Some(Caveat::More { count }),
            _ => None,
        }
    }

    /// Whether any of `notes`, which are all of a file, may mean that something is missing between two places in it. The
    /// first is before the second.
    pub(crate) fn any_loss_between(notes: &[Self], from: u64, to: u64) -> bool {
        let faults = notes.iter().filter_map(|note| match note {
            Self::Damaged(fault) => fault.at(),
            _ => None,
        });
        // They are kept in the order of the file, and no more after a while.
        let last = faults.clone().nth(KEPT - 1);
        faults.into_iter().any(|at| (from..to).contains(&at)) || last.is_some_and(|last| last < to)
    }
}

/// What is wrong with a file, and where.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Fault {
    /// In an MP4 or `QuickTime` file.
    #[error(transparent)]
    Mp4(#[from] media_isobmff::Error),

    /// In a Matroska or `WebM` file.
    #[error(transparent)]
    Matroska(#[from] media_matroska::Error),

    /// In a FLAC file.
    #[error("byte {at}: {kind}")]
    Flac {
        /// Offset of the block or frame that is damaged.
        at: u64,

        /// What is wrong with it.
        kind: media_flac::ErrorKind,
    },

    /// In a WAV file.
    #[error(transparent)]
    Wav(#[from] media_wav::Error),

    /// In an MPEG transport stream.
    #[error("byte {at}: {kind}")]
    MpegTs {
        /// Packet offset or the end of the part that was read.
        at: u64,

        /// What went wrong.
        kind: MpegTsFault,
    },

    /// In an Ogg file.
    #[error("byte {at}: {kind}")]
    Ogg {
        /// Offset of the page or packet, or whatever else is damaged.
        at: u64,

        /// What is wrong with it.
        kind: OggFault,
    },

    /// In a JPEG file.
    #[error(transparent)]
    Jpeg(media_jpeg::Error),

    /// In a PNG file.
    #[error(transparent)]
    Png(media_png::Error),
}

impl Fault {
    /// Offset of what is wrong, if that is known.
    pub(crate) const fn at(&self) -> Option<u64> {
        match self {
            Self::Mp4(error) => Some(error.at),
            Self::Matroska(error) => Some(error.at),
            Self::Wav(error) => Some(error.at),
            Self::Flac { at, .. } | Self::MpegTs { at, .. } | Self::Ogg { at, .. } => Some(*at),
            Self::Jpeg(_) | Self::Png(_) => None,
        }
    }
}

/// Damaged things to keep, and names of things that were not read. A file can be made to have millions.
const KEPT: usize = 1000;

/// Collects notes while a file is read.
#[derive(Default)]
pub(crate) struct Notes {
    list: Vec<Note>,

    /// Where the first thing of each name is that was not read, and how many there are.
    not_read: BTreeMap<String, (u64, u64)>,

    damaged: usize,

    /// What is damaged or was not read, and no longer kept.
    more: u64,
}

impl Notes {
    pub(crate) fn push(&mut self, note: Note) {
        self.list.push(note);
    }

    pub(crate) fn damaged(&mut self, fault: Fault) {
        self.damaged += 1;
        if self.damaged <= KEPT {
            self.push(Note::Damaged(fault));
        } else {
            self.more += 1;
        }
    }

    pub(crate) fn ogg(&mut self, at: u64, kind: OggFault) {
        self.damaged(Fault::Ogg { at, kind });
    }

    pub(crate) fn first_damage(&self) -> Option<&Fault> {
        self.list.iter().find_map(|note| match note {
            Note::Damaged(fault) => Some(fault),
            _ => None,
        })
    }

    /// Notes an atom that was not read, unless it only says where things are or fills space. Gives its name if
    /// it is kept.
    pub(crate) fn atom(&mut self, atom: &Atom) -> Option<String> {
        let is_structure = matches!(
            &atom.code.0,
            b"mdat" | b"free" | b"skip" | b"wide" | b"junk" | b"sidx" | b"mfra" | b"styp" | b"mfhd"
        );
        let name = atom.code.to_string();
        (!is_structure && self.not_read(name.clone(), atom.at)).then_some(name)
    }

    /// The same for an element.
    pub(crate) fn element(&mut self, element: &Element) {
        let is_structure = matches!(
            element.id,
            Id::SEEK_HEAD | Id::CUES | Id::POSITION | Id::PREV_SIZE | Id::VOID | Id::CRC_32
        );
        if !is_structure {
            self.not_read(element.id.to_string(), element.at);
        }
    }

    /// Notes something by name. Says whether it is kept.
    pub(crate) fn not_read(&mut self, name: String, at: u64) -> bool {
        if self.not_read.len() == KEPT && !self.not_read.contains_key(&name) {
            self.more += 1;
            return false;
        }
        let (first, known) = self.not_read.entry(name).or_insert((at, 0));
        *first = at.min(*first);
        *known += 1;
        true
    }

    /// Everything noted: first what is wrong, then what was not read, both in the order of the file. Last
    /// comes how much is left out.
    pub(crate) fn finish(self) -> Vec<Note> {
        let not_read = self.not_read.into_iter();
        let mut not_read: Vec<_> = not_read
            .map(|(name, (at, count))| (at, Note::NotRead { name, at, count }))
            .collect();
        not_read.sort_by_key(|&(at, _)| at);
        let mut list = self.list;
        list.extend(not_read.into_iter().map(|(_, note)| note));
        let count = self.more;
        list.extend((count > 0).then_some(Note::More { count }));
        list
    }
}
