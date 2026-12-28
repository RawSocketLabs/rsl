//! What a new MP4 file says besides its packets.

use media_isobmff::{Preface, TrackPreface, WriteError};
use media_types::Edit;

use crate::Mp4;

/// Where that comes from.
pub(crate) enum Header<'a> {
    /// An MP4 file, whose `moov` this is.
    Copied { stored: &'a Mp4, moov: &'a [u8] },
}

impl Header<'_> {
    /// What it says of the whole file.
    pub(super) fn movie(&self) -> Result<Preface, WriteError> {
        let Self::Copied { stored, moov } = self;
        Preface::copied(stored.file_type.as_ref(), &stored.movie, moov)
    }

    /// What it says of the track with this index in the source, of which `edits` are to play.
    pub(super) fn track(&self, index: u32, edits: &[Edit]) -> Result<TrackPreface, WriteError> {
        let Self::Copied { stored, moov } = self;
        let mut track = stored.tracks[index as usize].clone();
        track.timing.edits = edits.to_vec();
        TrackPreface::copied(&track, &stored.movie, moov)
    }
}
