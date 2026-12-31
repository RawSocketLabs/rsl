//! Tracks that were not in a Matroska file before.

use alloc::string::String;
use alloc::vec::Vec;

use crate::ebml::{Field, Id, Notes};
use crate::encode::Elements;
use crate::track::{Audio, Kind, Language, Track};
use crate::video::{Shape, Video};
use crate::{Entry, ErrorKind, WriteError};

/// What to say of a track that comes from some other kind of file.
///
/// ```
/// use media_matroska::{Audio, Entry, Kind, NewTrack};
///
/// let mut track = NewTrack::new(1, Kind::Audio, "A_OPUS");
/// track.setup = Some(b"OpusHead\x01\x02\x38\x01\x80\xBB\0\0\0\0\0".to_vec());
/// track.audio = Some(Audio::new(48_000.0, 2));
/// track.delay = 6_500_000;
/// track.preroll = 80_000_000;
/// let entry = Entry::new(&track)?;
/// # assert_eq!(entry.uid(), Some(1));
/// # Ok::<(), media_matroska::WriteError>(())
/// ```
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct NewTrack {
    /// Its `TrackUID`: any number but 0 that no other track of the file has. Tags name it by this.
    pub uid: u64,

    /// What it carries.
    pub kind: Kind,

    /// Matroska's name for the codec, such as `V_AV1` (RFC 9559 section 27.4 and the codec registry).
    pub codec: String,

    /// The codec's setup data, in the form that Matroska defines for this codec.
    pub setup: Option<Vec<u8>>,

    /// Name for people to read.
    pub name: Option<String>,

    /// Its language. [`Undeclared`](Language::Undeclared) means English; `und` is the code for one that is not
    /// known.
    pub language: Language,

    /// Whether it can be played at all.
    pub enabled: bool,

    /// Whether a player may pick it without being asked.
    pub default: bool,

    /// Whether a player should show these subtitles even when subtitles are off.
    pub forced: bool,

    /// How long every frame lasts, in nanoseconds, if they all last the same.
    pub frame: Option<u64>,

    /// What the codec adds before the first real sound, in nanoseconds. Players take this off every time, so
    /// the times given for its packets have to be later by as much.
    pub delay: u64,

    /// How long before a point players have to start decoding to get it right, in nanoseconds.
    pub preroll: u64,

    /// Size and look of its pictures.
    pub video: Option<Video>,

    /// Sample rate and channels.
    pub audio: Option<Audio>,
}

impl NewTrack {
    /// A track that players may pick, about which nothing else is said. Its language is not known.
    #[must_use]
    pub fn new(uid: u64, kind: Kind, codec: impl Into<String>) -> Self {
        Self {
            uid,
            kind,
            codec: codec.into(),
            setup: None,
            name: None,
            language: Language::Matroska("und".into()),
            enabled: true,
            default: true,
            forced: false,
            frame: None,
            delay: 0,
            preroll: 0,
            video: None,
            audio: None,
        }
    }

    /// The contents of its `TrackEntry`, except for its number.
    fn write(&self) -> Elements {
        let mut entry = Elements::new();
        entry.uint(Id::TRACK_UID, self.uid);
        entry.uint(Id::TRACK_TYPE, self.kind.into());
        entry.uint(Id::FLAG_ENABLED, self.enabled.into());
        entry.uint(Id::FLAG_DEFAULT, self.default.into());
        entry.uint(Id::FLAG_FORCED, self.forced.into());
        if let Some(frame) = self.frame {
            entry.uint(Id::DEFAULT_DURATION, frame);
        }
        if let Some(name) = &self.name {
            entry.binary(Id::NAME, name.as_bytes());
        }
        match &self.language {
            Language::Bcp47(tag) => entry.binary(Id::LANGUAGE_BCP_47, tag.as_bytes()),
            Language::Matroska(code) => entry.binary(Id::LANGUAGE, code.as_bytes()),
            Language::Undeclared => {}
        }
        entry.binary(Id::CODEC_ID, self.codec.as_bytes());
        if let Some(setup) = &self.setup {
            entry.binary(Id::CODEC_PRIVATE, setup);
        }
        if self.delay > 0 {
            entry.uint(Id::CODEC_DELAY, self.delay);
        }
        if self.preroll > 0 {
            entry.uint(Id::SEEK_PRE_ROLL, self.preroll);
        }
        if let Some(video) = &self.video {
            video.write(&mut entry);
        }
        if let Some(audio) = &self.audio {
            audio.write(&mut entry);
        }
        entry
    }

    /// The first element that says something else than it should, if a [`Reader`](crate::Reader) makes `read`
    /// of the entry.
    fn misread(&self, read: &Track) -> Option<Id> {
        let is_read = [
            (Id::TRACK_UID, read.uid == Some(self.uid)),
            (Id::TRACK_TYPE, read.kind == self.kind),
            (Id::FLAG_ENABLED, read.enabled == self.enabled),
            (Id::FLAG_DEFAULT, read.default == self.default),
            (Id::FLAG_FORCED, read.forced == self.forced),
            (Id::DEFAULT_DURATION, read.timing.frame == self.frame),
            (Id::NAME, read.name == self.name),
            (Id::LANGUAGE, read.language == self.language),
            (Id::CODEC_ID, read.codec == self.codec),
            (Id::CODEC_PRIVATE, read.private == self.setup),
            (Id::CODEC_DELAY, read.timing.delay == self.delay),
            (Id::SEEK_PRE_ROLL, read.timing.preroll == self.preroll),
            (Id::VIDEO, read.video == self.video),
            (Id::AUDIO, read.audio == self.audio),
        ];
        let wrong = is_read.into_iter().find(|&(_, is_read)| !is_read);
        wrong.map(|(id, _)| id)
    }
}

impl Entry {
    /// A track that was not in a Matroska file before. [`Index::add_packet`](crate::Index::add_packet) takes
    /// its frames.
    ///
    /// # Errors
    /// [`WriteError::Unstorable`] if a [`Reader`](crate::Reader) would not read all of it back as it was given:
    /// a `uid` or picture size of zero, say, or [`Kind::Other`] with the number of a kind that has a name. Also
    /// if the codec or language has anything but printable ASCII in it, or if the pictures are not flat, which
    /// takes more than this crate writes. A new track cannot declare alpha because
    /// its packets cannot supply block additions. Copied entries and blocks retain both.
    pub fn new(track: &NewTrack) -> Result<Self, WriteError> {
        if track.video.is_some_and(|video| video.alpha_mode != 0) {
            return Err(WriteError::Unstorable(Id::ALPHA_MODE));
        }
        let projection = track.video.and_then(|video| video.projection);
        if projection.is_some_and(|projection| projection.shape != Shape::Flat) {
            return Err(WriteError::Unstorable(Id::PROJECTION_PRIVATE));
        }
        for (id, text) in [
            (Id::CODEC_ID, track.codec.as_str()),
            (Id::LANGUAGE, track.language.as_str()),
        ] {
            // RFC 8794 section 7.4: only text for people may have other characters.
            let is_printable = text.bytes().all(|byte| matches!(byte, b' '..=b'~'));
            if text.is_empty() || !is_printable {
                return Err(WriteError::Unstorable(id));
            }
        }
        let children = track.write();
        let mut entry = Elements::new();
        entry.uint(Id::TRACK_NUMBER, 1);
        entry.raw(children.as_slice());
        let mut whole = Elements::new();
        whole.binary(Id::TRACK_ENTRY, entry.as_slice());
        let whole = Field::only(whole.as_slice(), Id::TRACK_ENTRY)?;
        let mut notes = Notes::new();
        let read = Track::read(&whole, 0, &mut notes);
        // A value it rejects may also be one it then misses.
        if let Some(fault) = notes.take_faults().into_iter().next() {
            return Err(match fault.kind {
                ErrorKind::BadValue(id) => WriteError::Unstorable(id),
                _ => fault.into(),
            });
        }
        if let Some(id) = track.misread(&read?) {
            return Err(WriteError::Unstorable(id));
        }
        Ok(Self {
            uid: Some(track.uid),
            kind: track.kind,
            frame: track.frame,
            parts: Vec::new(),
            children,
        })
    }
}
