//! `rmedia cut`, `rmedia remux` and `rmedia extract`: new files from what is in others.

use std::error::Error;
use std::iter;
use std::ops::Bound;
use std::time::Duration;

use clap::{ArgGroup, Args};
use media::{
    Caveat, Container, ElementaryPlan, Kind, Selection, Source, SubtitleFormat, SubtitlePlan,
};

use crate::document::{Output, Request, Selection as TracksToSave, Task};
use crate::files::{FileKind, Files};

/// Copy a stretch of time into a new file
///
/// Pictures and sound are copied as they are, so it is fast and loses nothing. The new file starts and ends
/// with the pictures that are on at these times. Frames from the keyframe before it are in the file too, and
/// players are told not to show them. Matroska and WebM files, and those with fragments, can't say that, so a
/// new one starts with that keyframe. What is printed says how much that is.
#[derive(Args)]
#[command(group = ArgGroup::new("part").args(["from", "to"]).required(true).multiple(true))]
#[expect(clippy::doc_markdown, reason = "people read it in a terminal")]
pub(crate) struct Cut {
    #[command(flatten)]
    files: CopyFiles,

    #[command(flatten)]
    time: Time,
}

/// Copy everything into a new file that can play while it is still arriving
///
/// Copy pictures and sound without re-encoding. Use .mkv for Matroska or .mp4 for
/// MP4 with its index first. For a single H.264 (avc1) track in MP4 or MOV
/// use .ts or --as ts for MPEG-TS. If there are other tracks, select the video
/// with rmedia extract. Planning MPEG-TS needs temporary space for the output.
#[derive(Args)]
pub(crate) struct Remux {
    #[command(flatten)]
    files: CopyFiles,
}

/// Copy some of the tracks into a new file
///
/// Use rmedia inspect to list tracks. To write MPEG-TS from MP4 or MOV,
/// select one H.264 (avc1) video track and use .ts or --as ts. Planning needs
/// temporary space for the output.
///
/// For plain MP4 3GPP text (tx3g) or Matroska `S_TEXT/UTF8`, use .srt or .vtt.
/// For Matroska `S_TEXT/WEBVTT`, use .vtt to keep settings, styling
/// and inline timestamps. On a pipe select
/// --as srt or --as vtt. Choose --subtitles for a single subtitle track
/// or --track NUMBER. Only these text outputs take --from and --to.
/// They clip overlapping cues and count times from the start of the range.
///
/// For MPEG-TS input, use --elementary with one --track number to copy the
/// stream without transport headers or timestamps. The destination extension
/// has no effect in this mode.
#[derive(Args)]
pub(crate) struct Extract {
    #[command(flatten)]
    files: CopyFiles,

    #[command(flatten)]
    selection: Tracks,

    #[command(flatten)]
    time: Time,

    /// Extract one MPEG-TS audio or video track in its original elementary framing
    #[arg(long, conflicts_with_all = ["kind", "fragments", "from", "to"])]
    elementary: bool,
}

/// Select by kind or by one or more explicit track numbers.
#[derive(Args)]
#[command(group = ArgGroup::new("tracks").required(true))]
struct Tracks {
    /// All that are sound
    #[arg(long, group = "tracks")]
    audio: bool,

    /// All that are pictures
    #[arg(long, group = "tracks")]
    video: bool,

    /// All that are subtitles or other text
    #[arg(long, group = "tracks")]
    subtitles: bool,

    /// The one with this number. Can be given several times
    #[arg(long, value_name = "NUMBER", group = "tracks")]
    track: Vec<u32>,
}

/// What every command that copies is given.
#[derive(Args)]
struct CopyFiles {
    #[command(flatten)]
    files: Files,

    /// Pipe output. All copy commands take mp4, mov, mkv or webm. Defaults to the source container
    #[arg(long = "as", value_name = "KIND", hide_possible_values = true)]
    kind: Option<FileKind>,

    /// Make an MP4 file of fragments, each at least this long, for players in web pages
    #[arg(long, value_name = "TIME", value_parser = parse_time)]
    fragments: Option<Duration>,
}

/// What time of the source to take.
#[derive(Args, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Time {
    /// When to start, as in 1:02:03.5, 1:30 or 90
    #[arg(long, value_name = "TIME", value_parser = parse_time)]
    pub(crate) from: Option<Duration>,

    /// When to end, also counted from the start of the source
    #[arg(long, value_name = "TIME", value_parser = parse_time)]
    pub(crate) to: Option<Duration>,
}

/// An open source, and what kind of file is to be made of it.
struct Job<'a> {
    files: &'a Files,
    source: Source,
    container: Container,
}

impl Cut {
    pub(crate) fn request(&self) -> Result<Option<Request>, Box<dyn Error>> {
        self.files.files.request(|| Task::Cut {
            time: self.time,
            fragments: self.files.fragments,
        })
    }

    pub(crate) fn run(&self, out: &mut Output<'_>) -> Result<(), Box<dyn Error>> {
        let range = self.time.range()?;
        let target = self.files.target()?;
        if target == Some(Container::MpegTs) {
            return Err(Files::wrong(
                "MPEG-TS needs a complete track, use rmedia extract or remux",
            ));
        }
        let job = self.files.open(target)?;
        job.finish(&job.source.range(range), out)
    }
}

impl Remux {
    pub(crate) fn request(&self) -> Result<Option<Request>, Box<dyn Error>> {
        self.files.files.request(|| Task::Remux {
            fragments: self.files.fragments,
        })
    }

    pub(crate) fn run(&self, out: &mut Output<'_>) -> Result<(), Box<dyn Error>> {
        let job = self.files.open(self.files.target()?)?;
        job.finish(&job.source.range(..), out)
    }
}

impl Extract {
    pub(crate) fn request(&self) -> Result<Option<Request>, Box<dyn Error>> {
        let tracks = &self.selection;
        self.files.files.request(|| Task::Extract {
            tracks: TracksToSave::new(tracks.audio, tracks.video, tracks.subtitles, &tracks.track),
            elementary: self.elementary,
            time: self.time,
            fragments: self.files.fragments,
        })
    }

    pub(crate) fn run(&self, out: &mut Output<'_>) -> Result<(), Box<dyn Error>> {
        if self.elementary {
            let [track] = self.selection.track.as_slice() else {
                return Err(Files::wrong("--elementary needs exactly one --track"));
            };
            let files = &self.files.files;
            if let Some(path) = files.path()? {
                ElementaryPlan::check_destination(path)?;
            }
            let source = files.open_tracks()?;
            let plan = source.elementary(*track)?;
            return files.finish(plan, &source, None, out);
        }
        if let Some(format) = self.files.files.subtitle_format(self.files.kind)? {
            return self.subtitles(format, out);
        }
        if !self.time.is_empty() {
            return Err(Files::wrong(
                "extract takes --from and --to only for subtitles in .srt or .vtt. Use rmedia cut for a container",
            ));
        }
        let target = self.files.target()?;
        if target == Some(Container::MpegTs)
            && (self.selection.audio || self.selection.subtitles || self.selection.track.len() > 1)
        {
            return Err(Files::wrong(
                "MPEG-TS needs --video or one --track with H.264 video",
            ));
        }
        let job = self.files.open(target)?;
        let part = if self.selection.audio {
            job.source.only(Kind::Audio)
        } else if self.selection.video {
            job.source.only(Kind::Video)
        } else if self.selection.subtitles {
            job.source.only(Kind::Subtitle)
        } else {
            job.source.keep(self.selection.track.iter().copied())
        };
        job.finish(&part, out)
    }

    fn subtitles(
        &self,
        format: SubtitleFormat,
        out: &mut Output<'_>,
    ) -> Result<(), Box<dyn Error>> {
        if self.files.fragments.is_some() {
            return Err(Files::wrong("subtitle files cannot have --fragments"));
        }
        let selected = &self.selection;
        if !selected.subtitles && selected.track.len() != 1 {
            return Err(Files::wrong(
                "subtitle files need --subtitles or one --track",
            ));
        }
        let range = self.time.range()?;
        if self
            .time
            .from
            .into_iter()
            .chain(self.time.to)
            .any(|t| !t.subsec_nanos().is_multiple_of(1_000_000))
        {
            return Err(Files::wrong("subtitle times need whole milliseconds"));
        }
        let files = &self.files.files;
        if let Some(path) = files.path()? {
            SubtitlePlan::check_destination(path)?;
        }
        let source = files.open_tracks()?;
        let part = if selected.subtitles {
            source.only(Kind::Subtitle)
        } else {
            source.keep(selected.track.iter().copied())
        };
        let plan = part.range(range).subtitles_as(format)?;
        files.finish(plan, &source, None, out)
    }
}

impl CopyFiles {
    /// Resolve and validate any explicit destination before opening the input.
    fn target(&self) -> Result<Option<Container>, Box<dyn Error>> {
        self.files
            .container(self.kind)?
            .map(|container| self.in_fragments(container))
            .transpose()
    }

    /// A pipe without --as inherits its container from the source.
    fn open(&self, known: Option<Container>) -> Result<Job<'_>, Box<dyn Error>> {
        let source = self.files.open_tracks()?;
        let container = match known {
            Some(container) => container,
            None => self.in_fragments(Container::of_source(&source)?)?,
        };
        Ok(Job {
            files: &self.files,
            source,
            container,
        })
    }

    /// The same container, with fragments if they were asked for.
    fn in_fragments(&self, container: Container) -> Result<Container, Box<dyn Error>> {
        match (self.fragments, container) {
            (_, Container::Wav | Container::Flac | Container::OggOpus { .. }) => Err(Files::wrong(
                "use rmedia convert for WAV, FLAC or Ogg Opus output",
            )),
            (None, _) => Ok(container),
            (fragments, Container::Mp4 { .. }) => Ok(Container::Mp4 { fragments }),
            _ => Err(Files::wrong("only an MP4 file can have --fragments")),
        }
    }
}

impl Time {
    pub(crate) const fn is_empty(&self) -> bool {
        self.from.is_none() && self.to.is_none()
    }

    /// From when to when, where either can be left open.
    pub(crate) fn range(&self) -> Result<(Bound<Duration>, Bound<Duration>), Box<dyn Error>> {
        let from = self.from.unwrap_or_default();
        if self.to.is_some_and(|to| to <= from) {
            return Err(Files::wrong("--to has to be later than --from"));
        }
        let from = self.from.map_or(Bound::Unbounded, Bound::Included);
        let to = self.to.map_or(Bound::Unbounded, Bound::Excluded);
        Ok((from, to))
    }
}

impl Job<'_> {
    /// Makes the new file of `part`.
    fn finish(&self, part: &Selection<'_>, out: &mut Output<'_>) -> Result<(), Box<dyn Error>> {
        let plan = part.plan_as(self.container)?;
        // A program that fails ends its pipe as any other does, so nobody else may notice.
        let is_cut_off = self.files.is_piped_in() && plan.caveats().contains(&Caveat::Damaged);
        let problem = is_cut_off.then_some(
            "what was piped in is damaged or ended too early: the new file has the rest",
        );
        self.files.finish(plan, &self.source, problem, out)
    }
}

/// Reads seconds, or minutes or hours before them with a colon after each.
pub(crate) fn parse_time(text: &str) -> Result<Duration, &'static str> {
    let is_number =
        |text: &str| !text.is_empty() && text.bytes().all(|digit| digit.is_ascii_digit());
    let number = |text: &str| text.parse::<u64>().ok().filter(|_| is_number(text));
    let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
    let invalid = "it has to look like 1:02:03.5, 1:30 or 90";
    if !is_number(fraction) {
        return Err(invalid);
    }
    if fraction.trim_end_matches('0').len() > 9 {
        return Err("times must be exact to whole nanoseconds");
    }
    let time = || {
        let mut parts = whole.split(':');
        let mut seconds = number(parts.next()?)?;
        for (place, part) in parts.enumerate() {
            let part = number(part).filter(|&part| part < 60 && place < 2)?;
            seconds = seconds.checked_mul(60)?.checked_add(part)?;
        }
        let digits = fraction.bytes().chain(iter::repeat(b'0')).take(9);
        let nanoseconds = digits.fold(0, |sum, digit| sum * 10 + u32::from(digit - b'0'));
        Some(Duration::new(seconds, nanoseconds))
    };
    time().ok_or(invalid)
}
