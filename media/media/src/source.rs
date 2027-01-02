//! An open file.

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};

use media_isobmff::Reader;

use crate::input::Input;
use crate::note::Notes;
use crate::origin::{Origin, Spool};
use crate::{
    Action, Coverage, Error, ErrorKind, Flac, Length, Matroska, Mp4, MpegTs, Note, Ogg, Still,
    Track, Wav,
};

/// How every Matroska file starts: the ID of its EBML header.
const EBML: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];

/// Opens a file and finds out what is in it. The name plays no part in that.
///
/// The frames are not read, so this is fast however large the file is. What it takes grows with the tables
/// that say where frames are, not with what they claim. Images are read as a whole. In a
/// [transport stream](MpegTs), opening scans at most 16 MiB for the program directory.
///
/// # Errors
/// If it can't be read, is not media, or is too damaged for any track to be read. With less damage
/// it opens, and [`Source::notes`] and [`Source::coverage`] say what is wrong.
pub fn open(path: impl AsRef<Path>) -> Result<Source, Error> {
    let path = path.as_ref();
    let source = Origin::of_path(path)
        .and_then(|(origin, file, len)| Source::read(origin, Input::start(file, len)?));
    source.map_err(|kind| Error::new(Action::Open, path, kind))
}

/// Finds out what is in a file that comes through a pipe.
///
/// ```no_run
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let source = media::spool(std::io::stdin().lock())?;
/// source.plan("copy.mkv")?.run()?;
/// # Ok(())
/// # }
/// ```
///
/// All of it is stored first, because most files can only be understood, and none can be cut, without reading
/// some places twice. So this returns once the pipe has ended, and takes as much space on the disk as came
/// through it. A new file made of it needs its own space besides. Something that starts like none of the files that
/// this crate reads is refused right away. The copy has no name and is gone once the [`Source`] and all [`Plan`](crate::Plan)s
/// made of it are, even if the program is killed.
///
/// It is stored where the environment variable `TMPDIR` says, or else in `/var/tmp`, because `/tmp` is often kept in
/// memory. On Windows it is the folder for temporary files. [`spool_in`] takes a folder instead.
///
/// A program that fails halfway ends its pipe just as one that is done does. The file is then damaged at its end,
/// which [`Source::coverage`], [`Source::notes`] and [`Caveat::Damaged`](crate::Caveat::Damaged) say. Only a file with
/// fragments, or a live recording in Matroska, that ends right after a fragment or a cluster looks whole, and so
/// does a WAV file that does not say how long it is, as those that were written into a pipe do not. An image always does, and
/// only a [thumbnail](Source::thumbnail) of it shows what is missing. In an Ogg file,
/// [`OggStream::end`](crate::OggStream::end) says whether the last page there is meant to be the last. Of a FLAC file,
/// only [`Source::convert`] finds out, as nothing else reads its frames. Even that can't if the file does not say how
/// long it is and ends right after a frame. A transport stream can end anywhere after its program
/// maps without the damage being noticed when it is opened.
///
/// # Errors
/// As for [`open`], or if it can't be stored, which is [`Action::Store`] with the folder as its path.
pub fn spool(reader: impl Read) -> Result<Source, Error> {
    spool_in(reader, Spool::folder())
}

/// The same as [`spool`], with the copy in this folder. If a new file is made in the same one, that has to have the
/// space for both at once.
///
/// # Errors
/// As for [`spool`].
pub fn spool_in(mut reader: impl Read, folder: impl AsRef<Path>) -> Result<Source, Error> {
    let refused = |kind| Error::new(Action::Open, Path::new(Origin::PIPED), kind);
    let mut start = Vec::new();
    let read = reader.by_ref().take(Source::START).read_to_end(&mut start);
    read.map_err(|error| refused(error.into()))?;

    // A single sync byte can just as easily start something else, such as GIF.
    if start.len() as u64 == Source::START && MpegTs::candidate(&start) {
        let more = reader
            .by_ref()
            .take(MpegTs::PROBE - Source::START)
            .read_to_end(&mut start);
        more.map_err(|error| refused(error.into()))?;
    }
    if !Source::may_start_with(&start) {
        return Err(refused(ErrorKind::UnknownFormat));
    }
    let (spool, len) = Spool::fill(start.chain(reader), folder.as_ref())?;
    let input = Input::start(spool.read(), len);
    let source = input.and_then(|input| Source::read(Origin::Spool(spool), input));
    source.map_err(refused)
}

/// A file that was opened with [`open`], or came through a pipe with [`spool`].
///
/// `Display` gives what a person wants to know about it: a line for the file, one for each track, and
/// what was noted.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    origin: Origin,
    size: u64,
    length: Option<Length>,
    tracks: Vec<Track>,
    images: Vec<Still>,
    notes: Vec<Note>,
    coverage: Coverage,
    stored: Stored,
}

/// What a file holds, as its container stores it.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Stored {
    /// An MP4 or `QuickTime` file.
    Mp4(Mp4),

    /// A Matroska or `WebM` file.
    Matroska(Matroska),

    /// A FLAC file.
    Flac(Flac),

    /// A WAV file.
    Wav(Wav),

    /// The programs and streams of an MPEG transport stream.
    MpegTs(MpegTs),

    /// An Ogg file.
    Ogg(Ogg),

    /// A JPEG file.
    Jpeg(media_jpeg::Info),

    /// A PNG file.
    Png(media_png::Info),

    /// The primary image of an AVIF still.
    Avif(Still),

    /// A primary HEVC still item.
    Heic(Still),
}

/// What kind of file it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Format {
    /// MP4, M4A and their like.
    Mp4 {
        /// Whether samples may come in fragments, as in a stream.
        fragmented: bool,
    },

    /// `QuickTime`, mostly named `.mov`. A file that does not say what it is counts as this.
    QuickTime {
        /// Whether samples may come in fragments.
        fragmented: bool,
    },

    /// Matroska, mostly named `.mkv`.
    Matroska,

    /// `WebM`, the part of Matroska that browsers play.
    WebM,

    /// FLAC on its own, without a container.
    Flac,

    /// WAV. That includes RF64 and BW64, for files of more than 4 GiB: [`Wav::signature`] tells them apart.
    Wav,

    /// MPEG transport stream, usually named `.ts`.
    MpegTs,

    /// Ogg, mostly named `.opus` or `.ogg`, by what is in it.
    Ogg,

    /// JPEG, mostly named `.jpg`.
    Jpeg,

    /// PNG.
    Png,

    /// AVIF still image.
    Avif,

    /// HEVC Image File Format still.
    Heic,
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Mp4 { .. } => "MP4",
            Self::QuickTime { .. } => "QuickTime",
            Self::Matroska => "Matroska",
            Self::WebM => "WebM",
            Self::Flac => "FLAC",
            Self::Wav => "WAV",
            Self::MpegTs => "MPEG-TS",
            Self::Ogg => "Ogg",
            Self::Jpeg => "JPEG",
            Self::Png => "PNG",
            Self::Avif => "AVIF",
            Self::Heic => "HEIC",
        })
    }
}

impl Source {
    /// Bytes that an MP4 file needs for the name of its first atom.
    const SMALLEST: u64 = 8;

    /// Bytes that tell what a file is not.
    const START: u64 = 16;

    /// Whether there can be a file that starts with these bytes, which may be fewer than it takes to know.
    fn may_start_with(start: &[u8]) -> bool {
        start.starts_with(&EBML)
            || Flac::may_start_with(start)
            || Wav::may_start_with(start)
            || MpegTs::may_start_with(start)
            || Ogg::may_start_with(start)
            || Still::is_jpeg(start)
            || Still::is_png(start)
            || Reader::new().read(0, start).is_ok()
    }

    pub(crate) fn read(origin: Origin, mut input: Input<'_>) -> Result<Self, ErrorKind> {
        let mut notes = Notes::default();
        let (stored, coverage) = if input.bytes.starts_with(&EBML) {
            let (stored, coverage) = Matroska::read(&mut input, &mut notes)?;
            (Stored::Matroska(stored), coverage)
        } else if Flac::may_start_with(&input.bytes) {
            let (stored, coverage) = Flac::read(&mut input, &mut notes)?;
            (Stored::Flac(stored), coverage)
        } else if Wav::may_start_with(&input.bytes) {
            let (stored, coverage) = Wav::read(&mut input, &mut notes)?;
            (Stored::Wav(stored), coverage)
        } else if MpegTs::may_start_with(&input.bytes) {
            Self::transport_or_movie(&mut input, &mut notes)?
        } else if Ogg::may_start_with(&input.bytes) {
            let (stored, coverage) = Ogg::read(&mut input, &mut notes)?;
            (Stored::Ogg(stored), coverage)
        } else if Still::is_jpeg(&input.bytes) {
            let (stored, coverage) = Still::read_jpeg(&mut input)?;
            (Stored::Jpeg(stored), coverage)
        } else if Still::is_png(&input.bytes) {
            let (stored, coverage) = Still::read_png(&mut input, &mut notes)?;
            (Stored::Png(stored), coverage)
        } else if crate::avif::signature(&input.bytes) {
            let still = crate::avif::describe(Still::file(&mut input)?)?;
            (Stored::Avif(still), Coverage::Whole)
        } else if crate::heic::signature(&input.bytes) {
            let still = crate::heic::describe(Still::file(&mut input)?)?;
            (Stored::Heic(still), Coverage::Whole)
        } else if input.len < Self::SMALLEST {
            return Err(ErrorKind::UnknownFormat);
        } else {
            let is_heif = Still::is_heif(&input.bytes);
            let (stored, coverage) =
                Mp4::read(&mut input, &mut notes).map_err(|error| match error {
                    ErrorKind::NoTrackList(_) if is_heif => ErrorKind::Heif,
                    error => error,
                })?;
            (Stored::Mp4(stored), coverage)
        };
        let tracks = match &stored {
            Stored::Mp4(stored) => stored.describe(),
            Stored::Matroska(stored) => stored.describe(),
            Stored::Flac(stored) => vec![stored.describe()],
            Stored::Wav(stored) => vec![stored.describe()],
            Stored::MpegTs(stored) => stored.describe(),
            Stored::Ogg(stored) => stored.describe(),
            Stored::Jpeg(_) | Stored::Png(_) | Stored::Avif(_) | Stored::Heic(_) => Vec::new(),
        };
        let images = match &stored {
            Stored::Jpeg(stored) => vec![Still::of_jpeg(stored)],
            Stored::Png(stored) => vec![Still::of_png(stored)],
            Stored::Avif(still) | Stored::Heic(still) => vec![still.clone()],
            _ => Vec::new(),
        };
        let length = match &stored {
            Stored::Mp4(_) => Mp4::length(&tracks),
            Stored::Matroska(stored) => stored.length(),
            Stored::Ogg(_) => Ogg::length(&tracks),
            Stored::Flac(_) | Stored::Wav(_) => tracks.first().and_then(|track| track.length),
            Stored::MpegTs(_)
            | Stored::Jpeg(_)
            | Stored::Png(_)
            | Stored::Avif(_)
            | Stored::Heic(_) => None,
        };
        Ok(Self {
            origin,
            size: input.len,
            length,
            tracks,
            images,
            notes: notes.finish(),
            coverage,
            stored,
        })
    }

    /// A large leading atom can start with 0x47 and coincidentally contain
    /// a second transport header. Only fall back when a movie could start
    /// here, and prefer the original diagnostic if neither has tracks.
    fn transport_or_movie(
        input: &mut Input<'_>,
        notes: &mut Notes,
    ) -> Result<(Stored, Coverage), ErrorKind> {
        let movie = Reader::new().read(0, input.get(0..Self::START)?).is_ok();
        let transport = match MpegTs::read(input, notes) {
            Ok((stored, coverage)) => return Ok((Stored::MpegTs(stored), coverage)),
            Err(error @ ErrorKind::Io(_)) => return Err(error),
            Err(error) if !movie => return Err(error),
            Err(error) => error,
        };
        *notes = Notes::default();
        input.get(0..Self::START)?;
        match Mp4::read(input, notes) {
            Ok((stored, coverage)) => Ok((Stored::Mp4(stored), coverage)),
            Err(error @ ErrorKind::Io(_)) => Err(error),
            Err(_) => Err(transport),
        }
    }

    /// Whether anything that it should hold can't be read.
    pub(crate) fn is_damaged(&self) -> bool {
        let is_damage = |note: &Note| matches!(note, Note::Damaged(_) | Note::CutShort { .. });
        matches!(self.coverage, Coverage::Stopped(_)) || self.notes.iter().any(is_damage)
    }

    pub(crate) const fn origin(&self) -> &Origin {
        &self.origin
    }

    /// The path it was opened by. `None` if it came through a pipe. For [`Plan::result`](crate::Plan::result), the
    /// one it is to have, if that was said.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.origin.path()
    }

    /// Says where a file that is only planned is to be.
    pub(crate) fn set_path(&mut self, path: PathBuf) {
        self.origin = Origin::Planned(Some(path));
    }

    /// Its size in bytes.
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.size
    }

    /// What kind of file it is, by its contents.
    #[must_use]
    pub fn format(&self) -> Format {
        match &self.stored {
            Stored::Mp4(stored) => stored.format(),
            Stored::Matroska(stored) => stored.format(),
            Stored::Flac(_) => Format::Flac,
            Stored::Wav(_) => Format::Wav,
            Stored::MpegTs(_) => Format::MpegTs,
            Stored::Ogg(_) => Format::Ogg,
            Stored::Jpeg(_) => Format::Jpeg,
            Stored::Png(_) => Format::Png,
            Stored::Avif(_) => Format::Avif,
            Stored::Heic(_) => Format::Heic,
        }
    }

    /// How long it plays. For MP4 that is from the start of its first track to the end of its last, in
    /// nanoseconds unless one track is both.
    #[must_use]
    pub const fn length(&self) -> Option<Length> {
        self.length
    }

    /// Its tracks that can be read, in the order of the file. There is at least one, unless it is an image file.
    #[must_use]
    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    /// The image of an image file. All other files have none here, even if there are some in them, such as a cover.
    ///
    /// There may be several once more kinds of files can be read, and then the first is the one to show. Of a JPEG file
    /// only the first image is listed, though those of some cameras have more, such as a preview.
    #[must_use]
    pub fn images(&self) -> &[Still] {
        &self.images
    }

    /// What is damaged, and what was not read.
    #[must_use]
    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    /// How much of it was read.
    #[must_use]
    pub const fn coverage(&self) -> &Coverage {
        &self.coverage
    }

    /// Everything that was read, as the file stores it.
    #[must_use]
    pub const fn stored(&self) -> &Stored {
        &self.stored
    }
}
