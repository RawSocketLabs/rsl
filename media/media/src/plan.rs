//! A new file, worked out and ready to be written.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

use media_isobmff::Code;
use media_matroska::DocType;
use media_types::Span;
use tempfile::Builder;

use crate::input::{Input, Stamp};
use crate::output::Output;
use crate::remux::{FromMp4, Remux, Remuxed};
use crate::scan::Scan;
use crate::splice::{FromMatroska, Header, Splice, Spliced};
use crate::{Action, Error, ErrorKind, Format, Matroska, Mp4, Selection, Source, Stored};

/// A new file that is worked out to the last byte and not written yet.
///
/// `Display` says what will be in it, in the same lines as for a [`Source`], and what is not as one might
/// expect. Tracks go by their index in the source from there on.
#[derive(Clone, Debug)]
#[must_use = "nothing is written until it is run"]
pub struct Plan {
    pub(crate) from: PathBuf,
    stamp: Option<Stamp>,

    output: Output,
    result: Source,
    tracks: Vec<u32>,

    /// How many tracks the source has.
    pub(crate) of_tracks: usize,

    range: Option<Range<Duration>>,

    /// Whether the end of `range` is that of the source.
    pub(crate) to_end: bool,

    hidden: Vec<Hidden>,
    caveats: Vec<Caveat>,
}

/// What a new file holds of a track and does not show.
///
/// Frames are copied as they are, and most can only be decoded after others. So a cut has to start with the
/// keyframe before it, and players are told to show nothing until the cut proper. Some take no notice of
/// that, and anyone can look at it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Hidden {
    /// The track's index in the source.
    pub track: u32,

    /// How much time there is before the first that is shown.
    pub before: Duration,

    /// How much there is that is skipped between two that are.
    pub between: Duration,

    /// How much there is after the last.
    pub after: Duration,

    /// Size of the frames in it that are not shown at all.
    pub bytes: u64,
}

/// Something about a new file that is not as one might expect. Tracks go by their index in the source.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Caveat {
    /// The source is damaged. What can't be read of it is not in the new file. If that is before the first frame
    /// of a Matroska file, a track may be missing, so the new file is not named as the source is: see
    /// [`keep`](Source::keep).
    Damaged,

    /// The new file starts earlier or ends later than was asked for, or than the source plays, or both, because
    /// pictures in that time depend on others that are not in it. Only an MP4 or `QuickTime` file can hide
    /// those instead.
    Wider {
        /// How much earlier it starts.
        before: Duration,

        /// How much later it ends.
        after: Duration,
    },

    /// A track that was asked for has nothing to copy in the time that was, or only pictures that need others
    /// from before, so it is not in the new file.
    LeftOut {
        /// The track.
        track: u32,
    },

    /// A track can't be moved to another kind of file yet, so it is not in the new one. It is neither video nor
    /// sound: those have to be left out by name, with a [`Selection`].
    Unsupported {
        /// The track.
        track: u32,

        /// What it holds, by the name of the codec, and what the source calls that.
        codec: String,
    },

    /// A track of a new Matroska file starts later than it should: with the next keyframe, if another track
    /// decided where the file starts, or with the next block of sound, if those are long and say how long.
    StartsLate {
        /// The track.
        track: u32,

        /// How much of it is missing.
        by: Duration,
    },

    /// A video track of a new Matroska file starts before it does in the source, with pictures that others
    /// depend on. An MP4 file can hide those.
    StartsEarly {
        /// The track.
        track: u32,

        /// How much earlier it starts.
        by: Duration,
    },

    /// The source ends before the last frames of a track, which are not in the new file.
    CutShort {
        /// The track.
        track: u32,
    },

    /// There is no keyframe before the cut, or none is marked. All frames from the first on were copied, or
    /// from the start of the cut if another track of a Matroska file decided that. The first may still not be
    /// decoded right.
    NoKeyframe {
        /// The track.
        track: u32,
    },

    /// A track is not meant to be played, as the source has it too. A Matroska file made of an MP4 one has it as
    /// one that players should not choose on their own, so that people still can. The two are the same in an MP4
    /// file, so only those that are not to be played at all are named here if one is made.
    Disabled {
        /// The track.
        track: u32,
    },

    /// Time is missing between some frames of the source, or they overlap. The new file can't say so, and the
    /// ones before last longer or shorter instead.
    Gaps {
        /// The track.
        track: u32,

        /// How many there are.
        count: u64,

        /// The longest.
        longest: Span,
    },

    /// The source goes on after its proper end. None of that is in the new file.
    Trailing {
        /// Offset of the first byte.
        at: u64,
    },

    /// The frames of a track have what a decoder needs to start with, which may change on the way. The new file
    /// says so, and has what the source had of it at the start, but some players only look there.
    SetupInFrames {
        /// The track.
        track: u32,
    },

    /// A track says what its colors mean, but not whether they use all values or, as in broadcasting, only those
    /// from 16 to 235. An MP4 file has to say one of the two, so the new one says the second, which is by far the
    /// most common. The frames may say it too, which this crate does not read of every codec.
    RangeAssumed {
        /// The track.
        track: u32,
    },

    /// A track is put together from others, such as the pictures for each eye, and not all of those are in the
    /// new file.
    Incomplete {
        /// The track.
        track: u32,
    },

    /// The source has tags between its frames, as a live stream has when the next song starts. In the new file
    /// they are all at the start, so it no longer says when each begins to hold.
    TagsMoved,

    /// Something in the source is not in the new file, because it may not hold there or can't be read.
    NotCopied {
        /// What the source calls it, such as `sgpd` or `Tags`.
        name: String,

        /// How many there are.
        count: u64,
    },

    /// There is more that is damaged or not copied than is named.
    More {
        /// How many things.
        count: u64,
    },

    /// Something was copied as it is, and is about times that a cut has changed.
    Outdated {
        /// What it is called: `chpl`, a list of chapters; `iTunSMPB`, where sound starts and ends; `tmcd`, a
        /// track with the time code of its first picture; or `hint`, a track of hints for streaming.
        name: String,
    },
}

/// Bytes to copy at once.
const BUFFER: usize = 1 << 18;

/// Handlers of tracks that count from the start of the source. A time code is still right for a player that
/// takes the edits into account, but many only read the first.
const COUNTED: [[u8; 4]; 2] = [*b"tmcd", *b"hint"];

/// The kind of a new file.
#[derive(Clone, Copy, Debug)]
enum Target {
    /// That of the source.
    Same,

    Mp4,

    Matroska(DocType),
}

impl Target {
    /// What a file with the name `to` is to be, if one can be made of the source.
    fn of_name(source: Format, to: &Path) -> Result<Self, ErrorKind> {
        let ending = to.extension().and_then(OsStr::to_str);
        let ending = ending.unwrap_or_default().to_ascii_lowercase();
        let target = match (&ending[..], source) {
            ("mp4" | "m4a" | "m4b" | "m4v", Format::Mp4 { .. })
            | ("mov", Format::QuickTime { .. })
            | ("mkv" | "mka" | "mks" | "mk3d", Format::Matroska)
            | ("webm" | "weba", Format::WebM) => Self::Same,
            ("mp4" | "m4a" | "m4b" | "m4v", Format::Matroska | Format::WebM) => Self::Mp4,
            ("mkv" | "mka" | "mks" | "mk3d", _) => Self::Matroska(DocType::Matroska),
            ("webm" | "weba", Format::Mp4 { .. }) => Self::Matroska(DocType::WebM),
            ("mp4" | "m4a" | "m4b" | "m4v" | "mov" | "webm" | "weba", _) => {
                return Err(ErrorKind::OtherFormat(source));
            }
            _ => return Err(ErrorKind::UnknownName),
        };
        Ok(target)
    }
}

impl Plan {
    /// Works out the part of a file that `selection` says.
    pub(crate) fn new(selection: &Selection<'_>, to: &Path) -> Result<Self, Error> {
        let source = selection.source();
        let refuse = |kind: ErrorKind| Error::new(Action::Write, to, kind);
        let target = Target::of_name(source.format(), to).map_err(refuse)?;
        Self::check_free(to).map_err(refuse)?;
        let plan = match (source.stored(), target) {
            (Stored::Mp4(stored), Target::Matroska(kind)) => {
                Self::from_mp4(selection, stored, kind, to)
            }
            (Stored::Mp4(stored), _) => Self::of_mp4(selection, stored, to),
            (Stored::Matroska(stored), Target::Mp4) => Self::from_matroska(selection, stored, to),
            (Stored::Matroska(stored), Target::Matroska(kind)) => {
                Self::of_matroska(selection, stored, Some(kind), to)
            }
            (Stored::Matroska(stored), Target::Same) => {
                Self::of_matroska(selection, stored, None, to)
            }
        };
        plan.map_err(|kind| Error::new(Action::Copy, source.path(), kind))
    }

    /// Whether nothing is at `to`, not even a link that leads nowhere.
    fn check_free(to: &Path) -> Result<(), ErrorKind> {
        match to.symlink_metadata() {
            Ok(_) => Err(ErrorKind::Exists),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// Opens an MP4 file again, and reads its `moov`.
    fn moov(source: &Source, stored: &Mp4) -> Result<(File, Vec<u8>), ErrorKind> {
        let mut file = Source::reopen(source.path(), source.stamp())?;
        let moov = stored.movie.atom.range();
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(moov.start))?;
        let moov_len = moov.end - moov.start;
        Read::by_ref(&mut file)
            .take(moov_len)
            .read_to_end(&mut bytes)?;
        Ok((file, bytes))
    }

    /// What an MP4 file has outside `moov` and is not copied.
    fn outside(stored: &Mp4) -> impl Iterator<Item = Caveat> {
        let outside = stored.outside.iter();
        outside.map(|(name, &count)| Caveat::NotCopied {
            name: name.clone(),
            count,
        })
    }

    /// A Matroska or `WebM` file made of an MP4 one.
    fn from_mp4(
        selection: &Selection<'_>,
        stored: &Mp4,
        kind: DocType,
        to: &Path,
    ) -> Result<Self, ErrorKind> {
        let source = selection.source();
        let indices = selection.indices()?;
        let (file, moov) = Self::moov(source, stored)?;
        let from = FromMp4 {
            source,
            stored,
            moov: &moov,
            to: kind,
        };
        let mut input = Input::new(file, source.size(), FromMp4::CHUNK);
        let made = from.run(&indices, selection.range, &mut input);
        let file = Source::reopen(source.path(), source.stamp())?;
        let mut made = made?;
        made.caveats.extend(Self::outside(stored));
        Self::of_remuxed(source, made, file, to)
    }

    fn of_mp4(selection: &Selection<'_>, stored: &Mp4, to: &Path) -> Result<Self, ErrorKind> {
        let source = selection.source();
        let indices = selection.indices()?;
        let (file, bytes) = Self::moov(source, stored)?;
        let splice = Splice::of_mp4(stored, source.tracks(), source.size());
        let cut = splice.asked(selection.range)?;
        let header = Header::Copied {
            stored,
            moov: &bytes,
        };
        let Spliced {
            written,
            tracks,
            hidden,
            caveats: found,
        } = splice.run(&indices, cut, &header)?;

        let mut caveats = Vec::new();
        if source.is_damaged() {
            caveats.push(Caveat::Damaged);
        }
        caveats.extend(found);
        // What is in `moov` was copied, or was named above.
        caveats.extend(Self::outside(stored));
        if let Some(cut) = cut {
            caveats.extend(Self::outdated(&bytes));
            if splice.start.is_some_and(|start| cut.from > start) {
                let handlers = tracks
                    .iter()
                    .map(|&track| stored.tracks[track as usize].handler);
                let handlers = handlers.filter(|handler| COUNTED.contains(&handler.0));
                let names: BTreeSet<_> = handlers.map(|handler| handler.to_string()).collect();
                caveats.extend(names.into_iter().map(|name| Caveat::Outdated { name }));
            }
        }

        let range = cut.map(|cut| splice.range(cut, &tracks)).transpose()?;
        let (range, to_end) = range.unzip();
        let made = Remuxed {
            output: written.into(),
            tracks,
            range,
            to_end: to_end.unwrap_or(false),
            hidden,
            caveats,
        };
        Self::of_remuxed(source, made, file, to)
    }

    /// An MP4 file made of a Matroska or `WebM` one.
    fn from_matroska(
        selection: &Selection<'_>,
        stored: &Matroska,
        to: &Path,
    ) -> Result<Self, ErrorKind> {
        let source = selection.source();
        let indices = selection.indices()?;
        let open = || Source::reopen(source.path(), source.stamp());
        let input = Input::new(open()?, source.size(), Scan::CHUNK);
        let made = FromMatroska { source, stored }.run(&indices, selection.range, input);
        // If the source was changed meanwhile, that explains whatever went wrong.
        let file = open()?;
        Self::of_remuxed(source, made?, file, to)
    }

    fn of_matroska(
        selection: &Selection<'_>,
        stored: &Matroska,
        kind: Option<DocType>,
        to: &Path,
    ) -> Result<Self, ErrorKind> {
        let source = selection.source();
        let tracks = selection.indices()?;
        let open = || Source::reopen(source.path(), source.stamp());
        let made = Remux::run(source, stored, tracks, selection.range, kind, open()?);
        // If the source was changed meanwhile, that explains whatever went wrong.
        let file = open()?;
        Self::of_remuxed(source, made?, file, to)
    }

    fn of_remuxed(
        source: &Source,
        made: Remuxed,
        file: File,
        to: &Path,
    ) -> Result<Self, ErrorKind> {
        let Remuxed {
            output,
            tracks,
            range,
            to_end,
            hidden,
            caveats,
        } = made;
        let result = Source::read(to, Input::planned(&output, file)?, None)?;
        Ok(Self {
            from: source.path().into(),
            stamp: source.stamp(),
            output,
            result,
            tracks,
            of_tracks: source.tracks().len(),
            range,
            to_end,
            hidden,
            caveats,
        })
    }

    /// What `moov` holds that a cut makes wrong. It is in `udta` or `meta`, of the file or of a track.
    fn outdated(moov: &[u8]) -> impl Iterator<Item = Caveat> {
        let known = [&b"chpl"[..], b"iTunSMPB"];
        let mut found = [false; 2];
        let mut todo = vec![moov.get(8..).unwrap_or_default()];
        while let Some(mut atoms) = todo.pop() {
            while let Some((&[a, b, c, d, ref code @ ..], _)) = atoms.split_first_chunk::<8>() {
                let size = u32::from_be_bytes([a, b, c, d]) as usize;
                let Some(body) = atoms.get(8..size) else {
                    break;
                };
                if *code == Code::TRAK.0 {
                    todo.push(body);
                } else if code == b"udta" || code == b"meta" {
                    for (found, name) in found.iter_mut().zip(known) {
                        *found |= body.windows(name.len()).any(|window| window == name);
                    }
                }
                atoms = &atoms[size..];
            }
        }
        let found = known.into_iter().zip(found).filter(|&(_, found)| found);
        found.map(|(name, _)| Caveat::Outdated {
            name: String::from_utf8_lossy(name).into_owned(),
        })
    }

    /// The new file as [`open`](crate::open) will describe it once it is written.
    #[must_use]
    pub const fn result(&self) -> &Source {
        &self.result
    }

    /// The tracks that are in it, by their index in the source. In the new file they are numbered from 0 in
    /// this order.
    #[must_use]
    pub fn tracks(&self) -> &[u32] {
        &self.tracks
    }

    /// What time of the source it plays, to the nearest nanosecond, if it was cut. That can be a little apart
    /// from what was asked for: see [`Source::range`]. A new Matroska file can start with a keyframe from before
    /// the source starts to play. This is zero then, and [`Caveat::Wider`] has the rest.
    #[must_use]
    pub const fn range(&self) -> Option<&Range<Duration>> {
        self.range.as_ref()
    }

    /// What is in it and is not shown, for each track that has something. That can be so without a cut, as
    /// with the silence that most sound starts with. Nothing is said of new Matroska and `WebM` files, where a
    /// cut hides nothing: see [`Caveat::Wider`].
    #[must_use]
    pub fn hidden(&self) -> &[Hidden] {
        &self.hidden
    }

    /// What is not as one might expect.
    #[must_use]
    pub fn caveats(&self) -> &[Caveat] {
        &self.caveats
    }

    /// Writes the new file. It appears under its name only once it is complete. Until then it is a hidden file
    /// next to that, which is removed if anything fails, but not if the program is killed.
    ///
    /// # Errors
    /// If there is a file of that name by now, the source was changed since it was opened, or something can't
    /// be read or written. It can be run again then.
    pub fn run(&self) -> Result<(), Error> {
        let to = self.result.path();
        let writing = |error: io::Error| Error::new(Action::Write, to, error);
        let reading = |kind: ErrorKind| Error::new(Action::Copy, &self.from, kind);
        Self::check_free(to).map_err(|kind| Error::new(Action::Write, to, kind))?;
        let source = Source::reopen(&self.from, self.stamp).map_err(reading)?;

        let folder = to.parent().filter(|folder| !folder.as_os_str().is_empty());
        let mut builder = Builder::new();
        Self::let_others_read(&mut builder);
        let folder = folder.unwrap_or(Path::new("."));
        folder.metadata().map_err(writing)?;
        // The error also names the temporary file, which would puzzle people.
        let new = builder.tempfile_in(folder);
        let new = new.map_err(|error| writing(error.kind().into()))?;
        let mut out = BufWriter::with_capacity(BUFFER, new.as_file());
        let mut pieces = BufReader::new(&source);
        let mut buffer = vec![0; BUFFER];
        let mut at = 0;
        for (new, piece) in self.output.parts() {
            out.write_all(new).map_err(writing)?;
            if piece.is_empty() {
                continue;
            }
            // Unlike `seek`, this keeps what was read already.
            let found = pieces.seek_relative(piece.start.wrapping_sub(at).cast_signed());
            found.map_err(|error| reading(error.into()))?;
            at = piece.end;
            let mut left = piece.end - piece.start;
            while left > 0 {
                let count = usize::try_from(left).map_or(BUFFER, |left| left.min(BUFFER));
                let bytes = &mut buffer[..count];
                pieces.read_exact(bytes).map_err(|error| {
                    reading(if error.kind() == io::ErrorKind::UnexpectedEof {
                        ErrorKind::Changed
                    } else {
                        error.into()
                    })
                })?;
                out.write_all(bytes).map_err(writing)?;
                left -= count as u64;
            }
        }
        out.flush().map_err(writing)?;
        drop(out);
        let stamp = Stamp::of(&source).map_err(|error| reading(error.into()))?;
        if Some(stamp) != self.stamp {
            return Err(reading(ErrorKind::Changed));
        }
        match new.persist_noclobber(to) {
            Ok(_) => Ok(()),
            Err(failed) if failed.error.kind() == io::ErrorKind::AlreadyExists => {
                Err(Error::new(Action::Write, to, ErrorKind::Exists))
            }
            Err(failed) => Err(writing(failed.error)),
        }
    }

    /// Temporary files are for their owner alone. This one is to be like any new file.
    #[cfg(unix)]
    fn let_others_read(builder: &mut Builder<'_, '_>) {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt;

        builder.permissions(Permissions::from_mode(0o666));
    }

    #[cfg(not(unix))]
    fn let_others_read(_: &mut Builder<'_, '_>) {}
}
