//! A new file, worked out and ready to be written.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

use media_isobmff::Code;
use media_types::Span;
use tempfile::Builder;

use crate::exact::Exact;
use crate::input::{Input, Stamp};
use crate::splice::{Splice, Spliced};
use crate::{Action, Error, ErrorKind, Format, Mp4, Selection, Source, Stored};

/// A new file that is worked out to the last byte and not written yet.
///
/// `Display` says what will be in it, in the same lines as for a [`Source`], and what is not as one might
/// expect. Tracks go by their index in the source from there on.
#[derive(Clone, Debug)]
#[must_use = "nothing is written until it is run"]
pub struct Plan {
    pub(crate) from: PathBuf,
    stamp: Option<Stamp>,

    /// How the new file starts.
    head: Vec<u8>,

    /// What to copy after that.
    pieces: Vec<Range<u64>>,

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
    /// The source is damaged. What can't be read of it is not in the new file.
    Damaged,

    /// A track that was asked for shows nothing in the time that was, so it is not in the new file.
    LeftOut {
        /// The track.
        track: u32,
    },

    /// The source ends before the last frames of a track, which are not in the new file.
    CutShort {
        /// The track.
        track: u32,
    },

    /// There is no keyframe before the cut, or none is marked. All frames from the first on were copied, and
    /// the first may still not be decoded right.
    NoKeyframe {
        /// The track.
        track: u32,
    },

    /// A track is not meant to be played, as the source has it too.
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

    /// Something in the source is not in the new file, because it may not hold there or can't be read.
    NotCopied {
        /// What the source calls it, such as `sgpd`.
        name: String,

        /// How many there are.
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

impl Plan {
    /// Works out the part of a file that `selection` says.
    pub(crate) fn new(selection: &Selection<'_>, to: &Path) -> Result<Self, Error> {
        let source = selection.source();
        let refuse = |kind: ErrorKind| Error::new(Action::Write, to, kind);
        let Stored::Mp4(stored) = source.stored() else {
            return Err(refuse(ErrorKind::OtherFormat(source.format())));
        };
        Self::check_name(source.format(), to).map_err(refuse)?;
        Self::check_free(to).map_err(refuse)?;
        let plan = Self::of_mp4(selection, stored, to);
        plan.map_err(|kind| Error::new(Action::Copy, source.path(), kind))
    }

    /// Whether `to` is a name for a file like the source.
    fn check_name(source: Format, to: &Path) -> Result<(), ErrorKind> {
        let ending = to.extension().and_then(OsStr::to_str);
        let ending = ending.unwrap_or_default().to_ascii_lowercase();
        let is_quicktime = match &ending[..] {
            "mp4" | "m4a" | "m4b" | "m4v" => false,
            "mov" => true,
            _ => return Err(ErrorKind::UnknownName),
        };
        if is_quicktime == matches!(source, Format::QuickTime { .. }) {
            Ok(())
        } else {
            Err(ErrorKind::OtherFormat(source))
        }
    }

    /// Whether nothing is at `to`, not even a link that leads nowhere.
    fn check_free(to: &Path) -> Result<(), ErrorKind> {
        match to.symlink_metadata() {
            Ok(_) => Err(ErrorKind::Exists),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn of_mp4(selection: &Selection<'_>, stored: &Mp4, to: &Path) -> Result<Self, ErrorKind> {
        let source = selection.source();
        let indices = selection.indices()?;
        let mut file = Source::reopen(source.path(), source.stamp())?;
        let moov = stored.movie.atom.range();
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(moov.start))?;
        let moov_len = moov.end - moov.start;
        Read::by_ref(&mut file)
            .take(moov_len)
            .read_to_end(&mut bytes)?;

        let splice = Splice::new(stored, source.tracks(), source.size());
        let exact = |time| Exact::of_duration(time).ok_or(ErrorKind::TimeRange);
        let cut = selection
            .range
            .map(|(from, to)| splice.cut(exact(from)?, to.map(exact).transpose()?));
        let cut = cut.transpose()?;
        let Spliced {
            written,
            tracks,
            hidden,
            caveats: found,
        } = splice.run(&indices, cut, &bytes)?;

        let mut caveats = Vec::new();
        if source.is_damaged() {
            caveats.push(Caveat::Damaged);
        }
        caveats.extend(found);
        // What is in `moov` was copied, or was named above.
        caveats.extend(
            stored
                .outside
                .iter()
                .map(|(name, &count)| Caveat::NotCopied {
                    name: name.clone(),
                    count,
                }),
        );
        let start = splice.start().ok_or(ErrorKind::TimeRange)?;
        if let Some(cut) = cut {
            caveats.extend(Self::outdated(&bytes));
            if cut.from > start {
                let handlers = tracks
                    .iter()
                    .map(|&track| stored.tracks[track as usize].handler);
                let handlers = handlers.filter(|handler| COUNTED.contains(&handler.0));
                let names: BTreeSet<_> = handlers.map(|handler| handler.to_string()).collect();
                caveats.extend(names.into_iter().map(|name| Caveat::Outdated { name }));
            }
        }

        let mut pieces: Vec<Range<u64>> = Vec::new();
        for piece in written.pieces {
            match pieces.last_mut() {
                Some(last) if last.end == piece.range.start => last.end = piece.range.end,
                _ => pieces.push(piece.range),
            }
        }
        let size = written.head.len() as u64;
        let size = size
            + pieces
                .iter()
                .map(|piece| piece.end - piece.start)
                .sum::<u64>();
        let result = Source::read(to, Input::planned(written.head.clone(), size), None)?;

        // Tracks that are not copied may go on for longer.
        let ends = tracks.iter().filter_map(|&track| {
            let track = &source.tracks()[track as usize];
            let end =
                Exact::of_moment(track.start?)?.plus(Exact::of_span(track.length?.span())?)?;
            end.minus(start).map(Exact::duration)
        });
        let end = ends.max();
        let since = |time: Exact| {
            time.minus(start)
                .map(Exact::duration)
                .ok_or(ErrorKind::TimeRange)
        };
        let mut to_end = false;
        let range = cut.map(|cut| {
            let to = cut.to.map(since).transpose()?;
            let to = to.filter(|&to| end.is_none_or(|end| to < end));
            to_end = to.is_none();
            Ok::<_, ErrorKind>(since(cut.from)?..to.or(end).unwrap_or_default())
        });
        Ok(Self {
            from: source.path().into(),
            stamp: source.stamp(),
            head: written.head,
            pieces,
            result,
            tracks,
            of_tracks: source.tracks().len(),
            range: range.transpose()?,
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
    /// from what was asked for: see [`Source::range`].
    #[must_use]
    pub const fn range(&self) -> Option<&Range<Duration>> {
        self.range.as_ref()
    }

    /// What is in it and is not shown, for each track that has something. That can be so without a cut, as
    /// with the silence that most sound starts with.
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
        out.write_all(&self.head).map_err(writing)?;
        let mut pieces = BufReader::new(&source);
        let mut buffer = vec![0; BUFFER];
        let mut at = 0;
        for piece in &self.pieces {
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
