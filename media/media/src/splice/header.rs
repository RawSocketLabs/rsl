//! What a new MP4 file says besides its packets.

use media_isobmff::{Code, NewTrack, Preface, TrackPreface, WriteError};
use media_types::Edit;

use crate::Mp4;
use crate::coding::Aac;

/// Where that comes from.
pub(crate) enum Header<'a> {
    /// An MP4 file, whose `moov` this is.
    Copied { stored: &'a Mp4, moov: &'a [u8] },

    /// Another kind of file, with these tracks that are to be in the new one, by their index in that file.
    Made(Vec<Option<NewTrack>>),
}

impl Header<'_> {
    /// The kinds of file that a new one is. Every program that reads MP4 knows them.
    const KINDS: [Code; 3] = [Code::ISOM, Code(*b"iso2"), Code(*b"mp41")];

    /// What it says of the whole file.
    pub(super) fn movie(&self) -> Result<Preface, WriteError> {
        match self {
            Self::Copied { stored, moov } => {
                Preface::copied(stored.file_type.as_ref(), &stored.movie, moov)
            }
            Self::Made(_) => Ok(Preface::new(Code::ISOM, &Self::KINDS)),
        }
    }

    /// When the `AudioSpecificConfig` fixes the duration of one AAC frame
    /// in whole input ticks, that is what a decoder can actually skip.
    pub(super) fn aac_ticks(&self, index: u32, setup: u32) -> Option<u64> {
        let Self::Copied { stored, .. } = self else {
            return None;
        };
        let track = stored.tracks.get(index as usize)?;
        let entry = track.entries.get(setup as usize)?;
        let aac = Aac::read(entry.decoder_setup()?, entry.audio?.channels)?;
        let rate = u64::from(aac.rate?);
        let ticks = u64::from(aac.frame?) * u64::from(track.timing.clock.ticks_per_second());
        (rate > 0 && ticks.is_multiple_of(rate)).then(|| ticks / rate)
    }

    /// What it says of the track with this index in the source, of which `edits` are to play.
    pub(super) fn track(&self, index: u32, edits: &[Edit]) -> Result<TrackPreface, WriteError> {
        match self {
            Self::Copied { stored, moov } => {
                let mut track = stored.tracks[index as usize].clone();
                track.timing.edits = edits.to_vec();
                TrackPreface::copied(&track, &stored.movie, moov)
            }
            Self::Made(tracks) => {
                let track = tracks[index as usize].as_ref();
                let mut track = track.ok_or(WriteError::UnknownTrack(index))?.clone();
                track.edits = edits.to_vec();
                TrackPreface::new(&track)
            }
        }
    }
}
