//! Validate and export one text track without building a cue index.

mod cues;
mod timed;
mod webvtt;

use std::fmt;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use media_matroska::{Event, Id};

use self::cues::{Cues, Window};
use crate::input::Input;
use crate::new_file::NewFile;
use crate::origin::Origin;
use crate::scan::Scan;
use crate::show::Time;
use crate::{Action, Error, ErrorKind, Kind, Plain, Refusal, Selection, Stored};

/// Standalone UTF-8 subtitle syntax. See [`Selection::subtitles_as`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SubtitleFormat {
    /// `SubRip`, with numbered cues and commas before milliseconds.
    SubRip,

    /// `WebVTT` preserves native markup and escapes literal `S_TEXT/UTF8` text.
    WebVtt,
}

impl SubtitleFormat {
    /// Choose the output syntax by extension without accessing the path.
    /// Recognizes `.srt` and `.vtt` regardless of ASCII case.
    ///
    /// ```
    /// use media::SubtitleFormat;
    /// assert_eq!(SubtitleFormat::of_name("notes.SRT"), Some(SubtitleFormat::SubRip));
    /// assert_eq!(SubtitleFormat::of_name("en.vtt"), Some(SubtitleFormat::WebVtt));
    /// assert_eq!(SubtitleFormat::of_name("chapter.txt"), None);
    /// ```
    #[must_use]
    pub fn of_name(path: impl AsRef<Path>) -> Option<Self> {
        let extension = path.as_ref().extension()?.to_str()?;
        match extension.to_ascii_lowercase().as_str() {
            "srt" => Some(Self::SubRip),
            "vtt" => Some(Self::WebVtt),
            _ => None,
        }
    }
}

impl fmt::Display for SubtitleFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SubRip => "SubRip",
            Self::WebVtt => "WebVTT",
        })
    }
}

/// What prevents a subtitle track or block from becoming timed text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SubtitleFault {
    /// Packet timing or sample table damage prevents reliable MP4 playback.
    #[error("expected a complete MP4 text track with readable sample tables")]
    Movie,

    /// The sample description is not a local text setup we can represent.
    #[error("expected one supported self-contained tx3g sample description")]
    Description,

    /// A sample would interrupt another one or fall outside the declared presentation.
    #[error("MP4 text needs non-overlapping samples from zero or later within the movie duration")]
    Timeline,

    /// The edit list repeats, pauses or rescales the text.
    #[error("timed text supports one normal-speed edit after an optional initial gap")]
    Edits,

    /// The MP4 text field is malformed or incomplete.
    #[error("expected a byte count and valid UTF-8 or BOM-marked UTF-16 text")]
    Sample,

    /// Extra boxes would be lost in the requested subtitle syntax.
    #[error("unsupported tx3g modifiers, use WebVTT for bold, italic and underline")]
    Modifiers,

    /// An emphasis run is malformed or changes attributes we cannot carry.
    #[error("expected ordered tx3g styles within the text, keeping the font, size and color")]
    Style,

    /// The track has an unsupported setup or frame packing.
    #[error("expected Matroska text with no transformations except a stripped header")]
    Track,

    /// The source or part of the segment could not be read unambiguously.
    #[error("subtitle export needs one complete Matroska segment without damage")]
    Segment,

    /// The block does not contain exactly one standalone text cue.
    #[error("expected one visible subtitle per block without additions, codec changes or padding")]
    Block,

    /// The cue time cannot be represented on the output clock.
    #[error("expected a representable nonnegative subtitle time after edits or codec delay")]
    Time,

    /// Its end cannot be inferred from the next start, even in an ordered file.
    #[error("each subtitle needs a positive duration (BlockDuration in Matroska)")]
    Duration,

    /// One of the original boundaries falls between milliseconds.
    #[error("subtitle start and end must fall on whole milliseconds")]
    Precision,

    /// The next start precedes a previous start. Overlaps are allowed.
    #[error("subtitle start times must not go backwards")]
    Order,

    /// The cue exceeds the memory bound or the total cannot be counted.
    #[error("a subtitle exceeds 1 MiB or the output size does not fit")]
    Size,

    /// The body is invalid or would split one stored cue into several.
    #[error("expected nonempty UTF-8 subtitle text without NUL or blank lines")]
    Text,

    /// A line in the payload could be parsed as the next cue.
    #[error("a line of subtitle text looks like SubRip timing, try WebVTT instead")]
    TimingLine,

    /// Some `SubRip` readers insert line breaks into longer payloads.
    #[error("a SubRip line exceeds 4095 bytes, try WebVTT instead")]
    LongLine,

    /// Native cue syntax cannot be flattened without losing formatting.
    #[error("export Matroska WebVTT to .vtt to preserve its cue settings and markup")]
    WebVttOutput,

    /// The track is missing its signature or contains unexpected global data.
    #[error("expected a WebVTT header with only STYLE, REGION or NOTE blocks")]
    Header,

    /// A cue has unsupported, malformed or repeated supplementary data.
    #[error("expected one WebVTT addition with settings, a cue identifier and optional notes")]
    Addition,

    /// A demuxer could skip the whole cue as a non-cue block.
    #[error("a WebVTT cue ID is blank or starts with NOTE, STYLE, REGION or WEBVTT")]
    CueId,

    /// Two cues cannot share an identifier.
    #[error("a WebVTT cue identifier occurs more than once")]
    DuplicateId,

    /// Tracking unique names would exceed the scan's memory bound.
    #[error("WebVTT allows up to 65536 named cues and 8 MiB of identifiers in this exporter")]
    Identifiers,

    /// An inline timestamp is malformed, out of order or outside the cue.
    #[error("WebVTT inline timestamps must increase strictly inside the cue")]
    Timestamp,

    /// The selected interval would remove part of a timed text run.
    #[error("the range clips a WebVTT inline timestamp, extend the range to include it")]
    ClippedTimestamp,

    /// A cue could become another block on export.
    #[error("invalid WebVTT text or an unexpected timing arrow in a cue")]
    WebVttText,
}

/// A validated extraction of one subtitle track. Plans can be written
/// repeatedly. Each write checks the source and scans the blocks again.
#[derive(Clone, Debug)]
#[must_use]
pub struct SubtitlePlan<To = PathBuf> {
    /// Destination path or `()` before naming.
    to: To,

    /// The input and exact selection to replay.
    selected: Selected,

    /// Measurements from the entire first pass.
    totals: Totals,
}

/// Source identity and decisions that stay the same on both passes.
#[derive(Clone, Debug)]
struct Selected {
    /// Reopened and checked before and after each pass.
    from: Origin,

    /// Source length when opened.
    len: u64,

    /// MP4 stores the timeline in tables. Matroska stores it in each block.
    mp4: bool,

    /// Index of the track in the original file.
    track: u32,

    /// How to represent the text and timestamps.
    format: SubtitleFormat,

    /// Time span requested by the caller.
    window: Window,
}

/// Summary of emitted cues. Times are milliseconds on the new timeline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Totals {
    /// Number of cues written.
    count: u64,

    /// Total bytes including the header and cue separators.
    size: u64,

    /// Earliest start among the cues written.
    first: u64,

    /// Latest end, which can belong to an earlier overlapping cue.
    end: u64,
}

impl Selection<'_> {
    /// Export one MP4 or Matroska subtitle track as `SubRip` or `WebVTT`.
    ///
    /// ```no_run
    /// # fn main() -> Result<(), media::Error> {
    /// use media::{Kind, SubtitleFormat};
    /// let source = media::open("lecture.mkv")?;
    /// let plan = source.only(Kind::Subtitle).subtitles_as(SubtitleFormat::WebVtt)?;
    /// println!("{plan}");
    /// plan.named("lecture.vtt")?.run()?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// MP4 `tx3g` exports text and carries default and per-sample bold, italic
    /// and underline into `WebVTT`. Style offsets count Unicode scalars before
    /// line endings are normalized. Style runs must be ordered, disjoint and
    /// preserve the default font, size and color. Styled tracks require
    /// `WebVTT`. Other sample modifiers are unsupported. Empty samples clear
    /// the display. The track's edit list applies before clipping and supports
    /// one normal-speed play after an optional empty edit.
    ///
    /// A [range](Selection::range) clips cues at both ends and shifts
    /// them to the start of the range. Keep initial gaps and Matroska
    /// overlaps. MP4 text samples replace the display and must not overlap.
    /// Both formats use UTF-8 and LF line endings. `SubRip` keeps the text
    /// as supplied and rejects lines longer than 4095 bytes or resembling
    /// cue times. When converting plain text to `WebVTT`, all text is literal.
    ///
    /// `S_TEXT/WEBVTT` requires `WebVTT` output. It preserves global blocks,
    /// settings, cue IDs, comments and markup. Inline timestamps are stored
    /// relative to each block and become absolute on the output clock.
    /// This checks cue structure, not the semantics of CSS or markup.
    /// Planning scans the complete track without retaining the cue list.
    ///
    /// # Errors
    ///
    /// Select one supported track. Visible text requires exact millisecond
    /// timing. MP4 requires a single local description. Its length field
    /// counts at most 65,535 bytes of UTF-8 or BOM-marked UTF-16 per sample.
    /// Matroska must have one visible cue per block with an explicit positive
    /// duration. Cue times after codec delay and range bounds must be
    /// nonnegative whole milliseconds. A missing cue end, an empty selection,
    /// a damaged source, unreadable text or a restored cue larger than 1 MiB
    /// fails the plan. The same limit
    /// applies separately to each addition and the global header. Reject
    /// cuts through inline timestamps of retained cues. IDs must be unique
    /// across the track, at most 65,536 in number and 8 MiB in total. Refuse
    /// whitespace-only IDs or ones beginning with `NOTE`, `STYLE`, `REGION`
    /// or `WEBVTT` as some readers skip these cues.
    pub fn subtitles_as(&self, format: SubtitleFormat) -> Result<SubtitlePlan<()>, Error> {
        let source = self.source();
        let reading = |kind| Error::new(Action::Copy, source.origin().name(), kind);
        let indices = self.indices().map_err(reading)?;
        let [track] = indices[..] else {
            return Err(reading(ErrorKind::SubtitleInput));
        };
        let index = track as usize;
        if source.tracks()[index].kind != Kind::Subtitle {
            return Err(reading(ErrorKind::SubtitleInput));
        }
        let mp4 = match source.stored() {
            Stored::Matroska(stored)
                if matches!(
                    stored.tracks[index].codec.as_str(),
                    "S_TEXT/UTF8" | "S_TEXT/WEBVTT"
                ) =>
            {
                false
            }
            Stored::Mp4(stored)
                if stored.tracks[index]
                    .entries
                    .iter()
                    .any(|e| &e.codec.0 == b"tx3g") =>
            {
                true
            }
            _ => return Err(reading(ErrorKind::SubtitleInput)),
        };
        let selected = Selected {
            mp4,
            from: source.origin().clone(),
            len: source.size(),
            track,
            format,
            window: Window::new(self.range).map_err(reading)?,
        };
        let totals = selected.scan(io::sink(), source.origin().name())?;
        Ok(SubtitlePlan {
            to: (),
            selected,
            totals,
        })
    }
}

/// A second track table or a cluster nested inside one must not hide
/// a cue. The same applies to fields that change a track, its clock or
/// its payload. If they surface as unhandled, the reader would otherwise
/// proceed using defaults. Check every track, including unselected ones.
fn misplaced(event: &Event) -> Option<u64> {
    let other = match event {
        Event::Element(e) => std::slice::from_ref(e),
        Event::Header(header) => &header.other,
        Event::Info(info) => &info.other,
        Event::Track(track) => &track.other,
        Event::Block(block) => &block.other,
        _ => return None,
    };
    other
        .iter()
        .find(|e| match e.id {
            Id::EBML
            | Id::SEGMENT
            | Id::INFO
            | Id::TRACKS
            | Id::TRACK_ENTRY
            | Id::TRACK_TYPE
            | Id::TRACK_NUMBER
            | Id::TRACK_UID
            | Id::CODEC_ID
            | Id::CODEC_PRIVATE
            | Id::CODEC_DELAY
            | Id::TIMESTAMP_SCALE
            | Id::TRACK_TIMESTAMP_SCALE
            | Id::DEFAULT_DURATION
            | Id::CONTENT_ENCODINGS
            | Id::CONTENT_ENCODING
            | Id::CONTENT_ENCODING_SCOPE
            | Id::CONTENT_ENCODING_TYPE
            | Id::CONTENT_COMPRESSION
            | Id::CONTENT_COMP_ALGO
            | Id::CONTENT_COMP_SETTINGS
            | Id::BLOCK_ADDITION_MAPPING
            | Id::BLOCK_ADD_ID_VALUE
            | Id::BLOCK_ADD_ID_TYPE
            | Id::BLOCK_ADD_ID_NAME
            | Id::BLOCK_ADD_ID_EXTRA_DATA
            | Id::BLOCK_MORE
            | Id::BLOCK_ADD_ID
            | Id::BLOCK_ADDITIONAL
            | Id::CLUSTER
            | Id::TIMESTAMP
            | Id::BLOCK
            | Id::BLOCK_GROUP
            | Id::SIMPLE_BLOCK
            | Id::BLOCK_DURATION
            | Id::DISCARD_PADDING => true,
            Id::BLOCK_ADDITIONS | Id::CODEC_STATE => !matches!(event, Event::Block(_)),
            // TrackOperation and the retired TrackOffset are retained on
            // Track. Cues checks these when that track is selected.
            id if id == Id::TRACK_OPERATION || id.get() == 0x537f => {
                !matches!(event, Event::Track(_))
            }
            _ => false,
        })
        .map(|e| e.at)
}

impl Selected {
    fn scan(&self, mut out: impl Write, path: &Path) -> Result<Totals, Error> {
        let reading = |kind| Error::new(Action::Copy, self.from.name(), kind);
        let writing = |error: io::Error| Error::new(Action::Write, path, error);
        let file = self.from.open().map_err(reading)?;
        let mut input = Input::new(file, self.len, Scan::CHUNK);
        let totals = if self.mp4 {
            self.timed_text(&mut input, &mut out, path)?
        } else {
            let mut scan = Scan::new(input);
            let totals = self.matroska(&mut scan, &mut out, path)?;
            input = scan.source;
            totals
        };
        out.flush().map_err(writing)?;
        self.from.check(input.reading()).map_err(reading)?;
        if totals.count == 0 {
            return Err(reading(ErrorKind::NothingPlays));
        }
        Ok(totals)
    }

    fn matroska(
        &self,
        scan: &mut Scan<'_>,
        out: &mut impl Write,
        path: &Path,
    ) -> Result<Totals, Error> {
        let reading = |kind| Error::new(Action::Copy, self.from.name(), kind);
        let writing = |error: io::Error| Error::new(Action::Write, path, error);
        let refused = |at, kind| {
            reading(ErrorKind::refused(
                Some(self.track),
                Refusal::Subtitle { at, kind },
            ))
        };
        let damaged = |at| refused(at, SubtitleFault::Segment);
        let mut cues = None;
        let mut text = String::new();
        let mut addition = Vec::new();
        while let Some(event) = scan.next().map_err(reading)? {
            if let Some(at) = misplaced(&event) {
                return Err(damaged(at));
            }
            match event {
                Event::Track(track) if track.index == self.track => {
                    let at = track.element.at;
                    cues = Some(
                        Cues::new(*track, self.format, self.window)
                            .map_err(|kind| refused(at, kind))?,
                    );
                }
                Event::Block(block) if block.track == self.track => {
                    let at = block.element.at;
                    let cues = cues.as_mut().ok_or_else(|| damaged(at))?;
                    let (bytes, extra) = cues.payload(&block).map_err(|kind| refused(at, kind))?;
                    if bytes.end > self.len {
                        return Err(damaged(at));
                    }
                    // The input reuses its window on the next read.
                    let metadata = if let Some(element) = extra {
                        if element.body.end > self.len {
                            return Err(damaged(element.at));
                        }
                        let raw = scan
                            .source
                            .get(element.body.clone())
                            .map_err(|e| reading(e.into()))?;
                        let data = element
                            .codec_addition(raw)
                            .ok()
                            .flatten()
                            .ok_or_else(|| refused(element.at, SubtitleFault::Addition))?;
                        addition.clear();
                        addition.extend_from_slice(data);
                        Some(addition.as_slice())
                    } else {
                        None
                    };
                    let body = scan.source.get(bytes).map_err(|e| reading(e.into()))?;
                    cues.push(&block, body, metadata, &mut text)
                        .map_err(|kind| refused(at, kind))?;
                    out.write_all(text.as_bytes()).map_err(writing)?;
                }
                Event::Damaged(error) => return Err(damaged(error.at)),
                Event::Trailing(at) => return Err(damaged(at)),
                Event::Segment(s) if s.end.is_some_and(|end| end > self.len) => {
                    return Err(damaged(self.len));
                }
                _ => (),
            }
        }
        Ok(cues.ok_or_else(|| reading(ErrorKind::Changed))?.totals)
    }
}

impl<To> SubtitlePlan<To> {
    /// Selected index in the source file.
    #[must_use]
    pub const fn track(&self) -> u32 {
        self.selected.track
    }

    /// Syntax used for every cue.
    #[must_use]
    pub const fn format(&self) -> SubtitleFormat {
        self.selected.format
    }

    /// Number of cues in the output, including any clipped at the boundaries.
    #[must_use]
    pub const fn cues(&self) -> u64 {
        self.totals.count
    }

    /// Total output length in bytes.
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.totals.size
    }

    /// Start of the first cue on the output clock, including any initial wait.
    #[must_use]
    pub const fn first(&self) -> Duration {
        Duration::from_millis(self.totals.first)
    }

    /// Latest cue endpoint on the output clock.
    #[must_use]
    pub const fn end(&self) -> Duration {
        Duration::from_millis(self.totals.end)
    }

    fn copy(&self, out: impl Write, path: &Path) -> Result<(), Error> {
        let mut buffer = BufWriter::new(out);
        let result = self.selected.scan(&mut buffer, path);

        // Only scan may flush. A drop after a short write and a terminal
        // error must not retry the unwritten suffix.
        let _ = buffer.into_parts();
        if result? != self.totals {
            return Err(Error::new(
                Action::Copy,
                self.selected.from.name(),
                ErrorKind::Changed,
            ));
        }
        Ok(())
    }

    fn describe(&self, f: &mut fmt::Formatter<'_>, path: &Path) -> fmt::Result {
        let name = Plain(&path.to_string_lossy());
        let from = Plain(&self.selected.from.name().to_string_lossy());
        let plural = if self.cues() == 1 { "" } else { "s" };
        writeln!(
            f,
            "{name}  {}  {} cue{plural}  {} bytes",
            self.format(),
            self.cues(),
            self.size()
        )?;
        writeln!(
            f,
            "subtitles from track {} of {from}, first cue at {}, last end at {}",
            self.track(),
            Time(self.first()),
            Time(self.end())
        )
    }
}

impl SubtitlePlan<()> {
    /// Give the plan a file name. This keeps the format chosen during planning.
    ///
    /// # Errors
    /// The destination exists or its status could not be checked.
    pub fn named(self, path: impl Into<PathBuf>) -> Result<SubtitlePlan, Error> {
        let to = path.into();
        SubtitlePlan::check_destination(&to)?;
        Ok(SubtitlePlan {
            to,
            selected: self.selected,
            totals: self.totals,
        })
    }

    /// Write without seeking. The output may already have received data on failure.
    ///
    /// # Errors
    /// Reading or writing failed, or the source changed.
    pub fn write(&self, out: impl Write) -> Result<(), Error> {
        self.copy(out, Origin::Planned(None).name())
    }
}

impl SubtitlePlan {
    /// Check a destination before reading from a pipe.
    ///
    /// # Errors
    /// The path exists or its status could not be checked.
    pub fn check_destination(path: impl AsRef<Path>) -> Result<(), Error> {
        let path = path.as_ref();
        NewFile::check_free(path).map_err(|kind| Error::new(Action::Write, path, kind))
    }

    /// Publish the complete file without overwriting an existing destination.
    ///
    /// # Errors
    /// The path is taken, the source changed, or reading or writing failed.
    pub fn run(&self) -> Result<(), Error> {
        let new = NewFile::at(&self.to)?;
        self.copy(new.file(), &self.to)?;
        new.keep()
    }
}

impl fmt::Display for SubtitlePlan<()> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.describe(f, Origin::Planned(None).name())
    }
}

impl fmt::Display for SubtitlePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.describe(f, &self.to)
    }
}
