//! A new file, worked out and ready to be written.

mod mp2t;

use std::collections::BTreeSet;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

use media_isobmff::Code;
use media_matroska::DocType;
use media_types::Span;

use crate::exact::Exact;
use crate::input::Input;
use crate::new_file::NewFile;
use crate::origin::{Origin, Reading, Spool};
use crate::output::Output;
use crate::remux::{FromMp4, Remux, Remuxed};
use crate::scan::Scan;
use crate::splice::{Finish, FromMatroska, Header, Splice, Spliced};
use crate::{
    Action, Container, Error, ErrorKind, Format, Kind, Matroska, Mp4, Note, Selection, Source,
    Stored,
};

/// A new file that is worked out to the last byte and not written yet.
///
/// `Display` says what will be in it, in the same lines as for a [`Source`], and what is not as one might
/// expect. Tracks go by their index in the source from there on.
///
/// `To` is the path it is to have, or only what kind of file it is to be: see [`Source::plan_as`].
#[derive(Clone, Debug)]
#[must_use = "nothing is written until it is run"]
pub struct Plan<To = PathBuf> {
    to: To,

    pub(crate) from: Origin,

    /// Prepared bytes when the output pieces refer to a temporary file.
    prepared: Option<Prepared>,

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
    /// How the original decode and presentation timestamps move together on export.
    TransportStart {
        /// The source track.
        track: u32,

        /// Decode time of its first picture, before edits.
        original: crate::Moment,

        /// New decode time of that picture in 90 kHz ticks.
        dts: u64,

        /// Earliest presentation time of any picture in 90 kHz ticks.
        pts: u64,
    },

    /// The source is damaged. What can't be read of it is not in the new file. If that is before the first frame
    /// of a Matroska file, a track may be missing, so the new file is not named as the source is: see
    /// [`keep`](Source::keep).
    Damaged,

    /// The new file starts earlier or ends later than was asked for, or than the source plays, or both, because
    /// pictures in that time depend on others that are not in it. Only an MP4 or `QuickTime` file without
    /// fragments can hide those instead.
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

    /// A track starts later than it should, in a new Matroska file or one with fragments: with the next keyframe,
    /// if another track decided where the file starts. Or, in Matroska, with the next block of sound, if those are
    /// long and say how long. Or its first frames are missing or damaged in the source, and all times count from
    /// the first that is not.
    StartsLate {
        /// The track.
        track: u32,

        /// How much of it is missing.
        by: Duration,
    },

    /// A video track starts before it does in the source, with pictures that others depend on. Only an MP4 or
    /// `QuickTime` file without fragments can hide those.
    StartsEarly {
        /// The track.
        track: u32,

        /// How much earlier it starts.
        by: Duration,
    },

    /// Frames of the source are missing or damaged, so there is silence in their place. All that follows is still
    /// where it was.
    Silence {
        /// When it starts in the new file.
        at: Duration,

        /// How long it is.
        length: Duration,
    },

    /// The source plays nothing for a while: the track starts later than others, or stands still between two frames.
    /// The new file has silence then, so that everything is where it was.
    Pause {
        /// When it starts in the new file.
        at: Duration,

        /// How long it is.
        length: Duration,
    },

    /// Some frames of the source start before the ones before them end. Of what plays twice then, only the first is
    /// in the new file.
    Overlaps {
        /// The track.
        track: u32,

        /// How many there are.
        count: u64,

        /// The longest.
        longest: Duration,
    },

    /// A track is not in the new file, because that can only have sound.
    NotSound {
        /// The track.
        track: u32,

        /// What it carries.
        kind: Kind,
    },

    /// The source stores more bits than it says count, such as 24 in 32. Conversion reads
    /// all the stored bits. WAV and FLAC keep them and mark them all as valid. Opus is lossy
    /// and has no integer bit depth.
    SampleSize {
        /// How many it says count.
        counted: u8,

        /// How many there are.
        stored: u8,
    },

    /// Everything could be decoded, but the source has a checksum of its sound, and it is that of another. Either was
    /// changed after it was made, or the program that made it did it wrong.
    OtherSound,

    /// The last frames of a track are not in the new file. The source ends before them, or does not say when they
    /// are shown.
    CutShort {
        /// The track.
        track: u32,
    },

    /// The picture that is on at the time that was asked for is missing in the source. Another keyframe was taken, as
    /// [`Shot::keyframe`](crate::Shot::keyframe) allows.
    MissingPicture {
        /// The track.
        track: u32,
    },

    /// A part of the picture is missing or damaged in the source, or of one that it depends on, or something between them
    /// can't be read. In the new file such parts are gray, or from another picture.
    DamagedPicture {
        /// The track. `None` if the source is an image.
        track: Option<u32>,
    },

    /// Video conversion rounded samples to the output precision.
    VideoDepth {
        /// The track.
        track: u32,

        /// Source luma and chroma bit depths.
        bits: (u8, u8),
    },

    /// An AV1 file needs a transfer function when chroma siting is
    /// unspecified. The source gave neither, so the file signals BT.709.
    VideoTransferAssumed {
        /// The track.
        track: u32,
    },

    /// The source says that some edges of its pictures are not to be shown, but the picture has another size than it says.
    /// The new file has them all.
    Uncropped {
        /// The track.
        track: u32,
    },

    /// A video track does not say all about its colors, so the rest was taken for what is usual for pictures of that
    /// size. They may be a little off.
    ColorsAssumed {
        /// The track.
        track: u32,

        /// Which red, green and blue were assumed, as a number for `ColourPrimaries` in H.273: 1 for high definition, and 5
        /// or 6 for less. `None` if the track says it.
        primaries: Option<u8>,

        /// How the colors were assumed to be stored, as a number for `MatrixCoefficients`: 1 for high definition, and 5
        /// or 6 for less. `None` if the track says it.
        matrix: Option<u8>,
    },

    /// The image says what its colors mean, in a color profile or by numbers, but that is not known here, or not all of it.
    /// The rest was taken for that of sRGB, so they may be a little off.
    UnknownColors,

    /// The image is transparent in places, which a JPEG file can't be. In the new one there is white behind it.
    OnWhite,

    /// A track in an Ogg file does not say that it ends where it does. So it is if a recording or download was cut
    /// off, and with some programs always.
    NoEnd {
        /// The track.
        track: u32,
    },

    /// There is no keyframe before the cut, or none is marked. All frames from the first on were copied, or
    /// from the start of the cut if another track decided that, in a Matroska file or one with fragments. The first
    /// may still not be decoded right.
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

    /// An initial wait makes the edited duration longer than the stored sound.
    /// Some players then fail to trim the last packet at the edit boundary.
    AudioEnd {
        /// The audio track.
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

    /// Another FLAC or Ogg file follows in the source, as when files were put together without decoding them, or radio
    /// was recorded. None of its sound is in the new file.
    AnotherFile {
        /// Offset of its first byte.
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

    /// A track has frames without any sound in them, for which the decoder made some up from what came before. That is
    /// how the format is meant to be played: encoders leave out what is nearly silent, and programs that record a call
    /// put such a frame where one was lost.
    Concealed {
        /// The track.
        track: u32,

        /// How much of the new file that is. Where only part of a packet is played, it may be less.
        length: Duration,
    },

    /// The sound of a track is louder in places than the new file has numbers for. It is as loud as can be there.
    Clipped {
        /// The track.
        track: u32,

        /// How many samples are, counted in each channel.
        count: u64,
    },

    /// The sound was resampled. Filter peaks outside the encoder's input range are limited.
    /// This describes the operation. It does not report measured clipping.
    Resampled {
        /// The selected source track.
        track: u32,

        /// Input samples per second.
        from: u32,

        /// Output samples per second.
        to: u32,
    },

    /// A track does not say which speakers its channels are for. The new file uses the usual ones.
    SpeakersAssumed {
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

/// What was written to a temporary file during planning.
#[derive(Clone, Debug)]
pub(crate) enum Prepared {
    /// Encoded pictures and any interleaved sound.
    Encoded(Spool),

    /// Complete container bytes assembled from the original coded pictures.
    Copied(Spool),
}

impl Prepared {
    fn read(&self) -> Reading {
        match self {
            Self::Encoded(samples) | Self::Copied(samples) => samples.read(),
        }
    }
}

/// Bytes to copy at once.
const BUFFER: usize = 1 << 18;

/// Handlers of tracks that count from the start of the source. A time code is still right for a player that
/// takes the edits into account, but many only read the first.
const COUNTED: [[u8; 4]; 2] = [*b"tmcd", *b"hint"];

impl Plan<Container> {
    /// Works out the part of a file that `selection` says.
    pub(crate) fn new(selection: &Selection<'_>, to: Container) -> Result<Self, Error> {
        let source = selection.source();
        let format = source.format();
        let plan = match (source.stored(), to) {
            (_, Container::MpegTs) => Self::transport(selection, None).map(|(plan, _)| plan),
            (_, Container::Mp4 { .. } | Container::QuickTime) => {
                Self::movie(selection, to, Finish::FILE).map(|(plan, ())| plan)
            }
            (Stored::Mp4(stored), Container::Matroska) => {
                Self::from_mp4(selection, stored, DocType::Matroska, to)
            }
            (Stored::Mp4(stored), Container::WebM) if matches!(format, Format::Mp4 { .. }) => {
                Self::from_mp4(selection, stored, DocType::WebM, to)
            }
            (Stored::Matroska(stored), Container::Matroska) => {
                let kind = (format == Format::WebM).then_some(DocType::Matroska);
                Self::of_matroska(selection, stored, kind, to)
            }
            (Stored::Matroska(stored), Container::WebM) if format == Format::WebM => {
                Self::of_matroska(selection, stored, None, to)
            }
            (
                Stored::MpegTs(_)
                | Stored::Jpeg(_)
                | Stored::Png(_)
                | Stored::Avif(_)
                | Stored::Heic(_),
                _,
            ) => Err(ErrorKind::OtherFormat(format)),
            (_, Container::Wav | Container::Flac | Container::OggOpus { .. }) => {
                Err(ErrorKind::NeedsConversion)
            }
            _ => Err(ErrorKind::OtherFormat(format)),
        };
        plan.map_err(|kind| Error::new(Action::Copy, source.origin().name(), kind))
    }

    /// The same plan for a file at `path`, whatever its name ends in.
    ///
    /// # Errors
    /// If there is a file already.
    pub fn named(self, path: impl Into<PathBuf>) -> Result<Plan, Error> {
        let to = path.into();
        let free = NewFile::check_free(&to);
        free.map_err(|kind| Error::new(Action::Write, &to, kind))?;
        let mut result = self.result;
        result.set_path(to.clone());
        Ok(Plan {
            to,
            from: self.from,
            prepared: self.prepared,
            output: self.output,
            result,
            tracks: self.tracks,
            of_tracks: self.of_tracks,
            range: self.range,
            to_end: self.to_end,
            hidden: self.hidden,
            caveats: self.caveats,
        })
    }

    /// Writes the new file to `out`, such as a pipe or a connection. It is written from its first byte to its last
    /// without going back. To have it under a name, [`named`](Self::named) and [`run`](Plan::run) are better, as they
    /// leave nothing behind if something fails.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # std::env::set_current_dir("tests/clips")?;
    /// # let mut out = Vec::new();
    /// use media::Container;
    ///
    /// let plan = media::open("talk.mp4")?.plan_as(Container::Matroska)?;
    /// plan.write(&mut out)?;
    /// # assert_eq!(out.len() as u64, plan.result().size());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    /// If the source was changed since it was opened, or something can't be read or written. `out` may have some
    /// of the file by then. Whether the source was changed while this was reading it is only known at the end.
    pub fn write(&self, out: impl Write) -> Result<(), Error> {
        self.copy(out, self.result.origin().name())
    }

    /// Opens an MP4 file again, and reads its `moov`.
    pub(crate) fn moov(source: &Source, stored: &Mp4) -> Result<(Reading, Vec<u8>), ErrorKind> {
        let mut file = source.origin().open()?;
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
    pub(crate) fn outside(source: &Source, stored: &Mp4) -> impl Iterator<Item = Caveat> {
        let trailing = source.notes().iter().filter_map(|note| match *note {
            Note::Trailing { at } => Some(Caveat::Trailing { at }),
            _ => None,
        });
        let outside = stored.outside.iter();
        trailing.chain(outside.map(|(name, &count)| Caveat::NotCopied {
            name: name.clone(),
            count,
        }))
    }

    /// A Matroska or `WebM` file made of an MP4 one.
    fn from_mp4(
        selection: &Selection<'_>,
        stored: &Mp4,
        kind: DocType,
        to: Container,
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
        let file = source.origin().open()?;
        let mut made = made?;
        made.caveats.extend(Self::outside(source, stored));
        Self::of_remuxed(source, made, file, to)
    }

    /// Copy to a normal movie or a streaming presentation. Both make the
    /// same decisions about source edits, keyframes and track selection.
    pub(crate) fn movie<T>(
        selection: &Selection<'_>,
        to: Container,
        finish: Finish<T>,
    ) -> Result<(Self, T), ErrorKind> {
        let source = selection.source();
        match (source.stored(), source.format(), to) {
            (Stored::Mp4(stored), Format::Mp4 { .. }, Container::Mp4 { .. })
            | (Stored::Mp4(stored), Format::QuickTime { .. }, Container::QuickTime) => {
                Self::of_mp4(selection, stored, to, finish)
            }
            (Stored::Matroska(stored), _, Container::Mp4 { .. }) => {
                Self::from_matroska(selection, stored, to, finish)
            }
            (_, format, _) => Err(ErrorKind::OtherFormat(format)),
        }
    }

    fn of_mp4<T>(
        selection: &Selection<'_>,
        stored: &Mp4,
        to: Container,
        finish: Finish<T>,
    ) -> Result<(Self, T), ErrorKind> {
        let source = selection.source();
        let indices = selection.indices()?;
        let (file, bytes) = Self::moov(source, stored)?;
        let mut sampled = Vec::new();
        let mut splice = Splice::of_mp4(stored, source.tracks(), source.size());
        if selection.range.is_some() || finish.fit_fragments(to.fragments()) {
            let mut input = Input::new(file.again()?, source.size(), Scan::CHUNK);
            splice.inspect_hevc(stored, &indices, &mut input, &mut sampled)?;
        }
        if selection.range.is_some() || to.fragments().is_some() {
            source.origin().check(&file)?;
        }
        let cut = splice.asked(selection.range)?;
        let header = Header::Copied {
            stored,
            moov: &bytes,
        };
        let (
            Spliced {
                written,
                tracks,
                cut,
                origin,
                hidden,
                caveats: found,
            },
            layout,
        ) = splice.run(&indices, cut, &header, to.fragments(), finish)?;

        let mut caveats = Vec::new();
        if source.is_damaged() {
            caveats.push(Caveat::Damaged);
        }
        caveats.extend(found);
        // What is in `moov` was copied, or was named above.
        caveats.extend(Self::outside(source, stored));
        if cut.is_some() || origin != Exact::ZERO {
            caveats.extend(Self::outdated(&bytes));
            let start = splice.start.filter(|_| cut.is_some());
            if origin != start.unwrap_or(Exact::ZERO) {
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
        Ok((Self::of_remuxed(source, made, file, to)?, layout))
    }

    /// An MP4 file made of a Matroska or `WebM` one.
    fn from_matroska<T>(
        selection: &Selection<'_>,
        stored: &Matroska,
        to: Container,
        finish: Finish<T>,
    ) -> Result<(Self, T), ErrorKind> {
        let source = selection.source();
        let indices = selection.indices()?;
        let open = || source.origin().open();
        let input = Input::new(open()?, source.size(), Scan::CHUNK);
        let made = FromMatroska { source, stored }.run(
            &indices,
            selection.range,
            to.fragments(),
            input,
            finish,
        );
        // If the source was changed meanwhile, that explains whatever went wrong.
        let file = open()?;
        let (made, layout) = made?;
        Ok((Self::of_remuxed(source, made, file, to)?, layout))
    }

    fn of_matroska(
        selection: &Selection<'_>,
        stored: &Matroska,
        kind: Option<DocType>,
        to: Container,
    ) -> Result<Self, ErrorKind> {
        let source = selection.source();
        let tracks = selection.indices()?;
        let open = || source.origin().open();
        let made = Remux::run(source, stored, tracks, selection.range, kind, open()?);
        // If the source was changed meanwhile, that explains whatever went wrong.
        let file = open()?;
        Self::of_remuxed(source, made?, file, to)
    }

    pub(crate) fn prepared(
        source: &Source,
        made: Remuxed,
        samples: Prepared,
        to: Container,
    ) -> Result<Self, ErrorKind> {
        let mut plan = Self::of_remuxed(source, made, samples.read(), to)?;
        plan.prepared = Some(samples);
        Ok(plan)
    }

    fn of_remuxed(
        source: &Source,
        made: Remuxed,
        file: Reading,
        to: Container,
    ) -> Result<Self, ErrorKind> {
        let Remuxed {
            output,
            tracks,
            range,
            to_end,
            hidden,
            caveats,
        } = made;
        let result = Source::read(Origin::Planned(None), Input::planned(&output, file)?)?;
        Ok(Self {
            to,
            from: source.origin().clone(),
            prepared: None,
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
}

impl<To> Plan<To> {
    pub(crate) const fn encodes_video(&self) -> bool {
        matches!(self.prepared, Some(Prepared::Encoded(_)))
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
    /// from what was asked for: see [`Source::range`]. A new Matroska file, or one with fragments, can start with a
    /// keyframe from before the source starts to play, and end with a picture from after it stops. This leaves out
    /// both, and [`Caveat::Wider`] has them.
    #[must_use]
    pub const fn range(&self) -> Option<&Range<Duration>> {
        self.range.as_ref()
    }

    /// What is in it and is not shown, for each track that has something. That can be so without a cut, as
    /// with the silence that most sound starts with. A file with fragments hides no pictures, and nothing is said
    /// of new Matroska and `WebM` files, where a cut hides nothing: see [`Caveat::Wider`].
    #[must_use]
    pub fn hidden(&self) -> &[Hidden] {
        &self.hidden
    }

    /// What is not as one might expect.
    #[must_use]
    pub fn caveats(&self) -> &[Caveat] {
        &self.caveats
    }

    /// Inspect the planned bytes, keeping the original source check around
    /// any reads, including a failed inspection.
    pub(crate) fn inspect_output<T>(
        &self,
        inspect: impl FnOnce(&mut Input<'_>) -> Result<T, ErrorKind>,
    ) -> Result<T, ErrorKind> {
        let source = self.from.open()?;
        let (data, original) = match &self.prepared {
            Some(samples) => (samples.read(), Some(source)),
            None => (source, None),
        };
        let mut input = Input::planned(&self.output, data)?;
        let result = inspect(&mut input);
        self.from
            .check(original.as_ref().unwrap_or_else(|| input.reading()))?;
        result
    }

    /// Writes the whole file to `out`, which errors call `to`.
    pub(crate) fn copy(&self, out: impl Write, to: &Path) -> Result<(), Error> {
        self.output
            .copy(&self.from, self.prepared.as_ref(), out, to)
    }
}

impl Source {
    /// Stream the original bytes to a writer, including metadata, padding
    /// and any unrecognized or damaged parts. This works for both named
    /// files and [spooled input](crate::spool). For example, use a digest
    /// writer to identify the input to an edit.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let bytes = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/clips/talk.mp4"));
    /// let source = media::spool(&bytes[..])?;
    /// let mut original = Vec::new();
    /// source.write_original(&mut original)?;
    /// assert_eq!(original, bytes[..]);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    /// If the source has changed, is a planned [result](Plan::result)
    /// without original bytes, or reading, writing or flushing fails.
    /// A final check can still fail after all bytes have reached the writer.
    pub fn write_original(&self, out: impl Write) -> Result<(), Error> {
        Output::contiguous(self.size()).copy(self.origin(), None, out, Origin::Planned(None).name())
    }
}

impl Output {
    /// Read only from the original file or prepared spool associated with
    /// this output. Check the original again after the writer has flushed.
    fn copy(
        &self,
        from: &Origin,
        prepared: Option<&Prepared>,
        out: impl Write,
        to: &Path,
    ) -> Result<(), Error> {
        let reading = |kind: ErrorKind| Error::new(Action::Copy, from.name(), kind);
        let source = from.open().map_err(reading)?;
        let mut out = BufWriter::with_capacity(BUFFER, out);
        let (data, original) = match prepared {
            Some(samples) => (samples.read(), Some(source)),
            None => (source, None),
        };
        let mut pieces = BufReader::new(data);
        let result = self.transfer(&mut pieces, &mut out, from.name(), to);

        // A BufWriter otherwise retries buffered bytes on drop, even
        // after the caller's writer returned a non-recoverable error.
        // Only the explicit flush in transfer may finish the copy.
        let _ = out.into_parts();
        result?;
        from.check(original.as_ref().unwrap_or_else(|| pieces.get_ref()))
            .map_err(reading)
    }

    fn transfer(
        &self,
        pieces: &mut BufReader<Reading>,
        out: &mut impl Write,
        from: &Path,
        to: &Path,
    ) -> Result<(), Error> {
        let writing = |error: io::Error| Error::new(Action::Write, to, error);
        let reading = |kind: ErrorKind| Error::new(Action::Copy, from, kind);
        let mut buffer = vec![0; BUFFER];
        let mut at = 0;
        for (new, piece) in self.parts() {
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
        out.flush().map_err(writing)
    }
}

impl Plan {
    /// The same as [`Plan::new`], for a file whose name says what it is to be.
    pub(crate) fn at(selection: &Selection<'_>, to: &Path) -> Result<Self, Error> {
        let container = Container::of_new(to)?;
        Plan::new(selection, container)?.named(to)
    }

    /// Writes the new file. It appears under its name only once it is complete. Until then it is a hidden file
    /// next to that, which is removed if anything fails, but not if the program is killed.
    ///
    /// # Errors
    /// If there is a file of that name by now, the source was changed since it was opened, or something can't
    /// be read or written. It can be run again then.
    pub fn run(&self) -> Result<(), Error> {
        let new = NewFile::at(&self.to)?;
        self.copy(new.file(), &self.to)?;
        new.keep()
    }
}
