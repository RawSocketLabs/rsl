//! One static MPD and separate, independently addressable MP4 fragments.

mod files;

use std::fmt;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use media_types::{Segments, Span};

use crate::remux::AacTrack;

use self::files::Files;
use crate::show::{Plain, Time};
use crate::splice::Finish;
use crate::{Action, Container, Error, ErrorKind, Format, Kind, Plan, Selection};

const MANIFEST: &str = "index.mpd";

/// Package complete MP4 tracks as on-demand MPEG-DASH without re-encoding.
/// Select one progressive, constant-rate, square-pixel `avc1` track, one
/// mono or stereo AAC-LC track at 44.1 or 48 kHz, or both. Each needs
/// one clear configuration. Ranges and changes of speed are unsupported.
///
/// The original video and audio must start together. The shorter duration
/// sets the Period end and must still include part of both final frames.
/// The MPD carries the playback offsets. Audio files retain up to one
/// priming frame and less than one frame of padding, even when playback
/// excludes these samples. Players that ignore the Period end may play
/// the last frame in full.
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # std::env::set_current_dir("tests/clips")?;
/// # let folder = tempfile::tempdir()?;
/// # let directory = folder.path().join("stream");
/// use std::time::Duration;
///
/// let movie = media::open("talk.mp4")?;
/// let plan = movie.dash()
///     .segment_duration(Duration::from_secs(1))
///     .plan(&directory)?;
/// assert_eq!(plan.duration(), Duration::from_secs(2));
/// let video = plan.video().unwrap();
/// let audio = plan.audio().unwrap();
/// assert_eq!(video.segments().media.len(), 2);
/// assert_eq!(audio.playback_span().ticks, 96_000);
/// assert_eq!(audio.presentation_time_offset() - audio.first_timestamp(), 1024);
/// # if media::DashPlan::DIRECTORY_OUTPUT {
/// plan.run()?;
/// # assert_eq!(std::fs::read_to_string(directory.join("index.mpd"))?, plan.manifest());
/// # }
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
#[must_use = "choose the destination with plan or call prepare"]
pub struct Dash<'a> {
    /// The selected tracks and their source.
    selection: Selection<'a>,

    /// Decode time before looking for the next sync sample.
    interval: Duration,
}

impl<'a> Dash<'a> {
    pub(crate) fn new(selection: Selection<'a>) -> Self {
        Self {
            selection,
            interval: Duration::from_secs(6),
        }
    }

    /// Look for a sync sample after this much decode time. The default
    /// is six seconds. Zero tries every video sync sample and uses one
    /// second for audio. The last segment on each track can be shorter.
    pub const fn segment_duration(mut self, at_least: Duration) -> Self {
        self.interval = at_least;
        self
    }

    /// Plan a new directory without creating any output files.
    ///
    /// # Errors
    /// If [`DashPlan::check_directory`] or [`Self::prepare`] fails.
    pub fn plan(&self, directory: impl AsRef<Path>) -> Result<DashPlan, Error> {
        let directory = directory.as_ref();
        DashPlan::check_directory(directory)?;
        Ok(self.prepare()?.at(directory))
    }

    /// Plan the media segments and manifest without choosing a destination.
    /// Checks the planned MP4 timestamps and AVC headers, including IDR
    /// pictures at segment boundaries. Checks AAC setup, priming, padding,
    /// timing and payload ranges. Both tracks are copied without decoding.
    ///
    /// # Errors
    /// If the selection cannot be copied in full, pictures or timing do
    /// not meet the restrictions above, the source changes or the segment
    /// timeline or bandwidth cannot be represented in the MPD.
    pub fn prepare(&self) -> Result<DashPlan<()>, Error> {
        self.package()
            .map_err(|kind| Error::new(Action::Copy, self.selection.source().origin().name(), kind))
    }

    fn tracks(&self) -> Result<[Option<Selection<'a>>; 2], ErrorKind> {
        let source = self.selection.source();
        if !matches!(source.format(), Format::Mp4 { .. }) || self.selection.range.is_some() {
            return Err(ErrorKind::DashInput);
        }
        let mut picture = None;
        let mut sound = None;
        for index in self.selection.indices()? {
            let slot = match source.tracks()[index as usize].kind {
                Kind::Video => &mut picture,
                Kind::Audio => &mut sound,
                _ => return Err(ErrorKind::DashInput),
            };
            if slot.replace(source.keep([index])).is_some() {
                return Err(ErrorKind::DashInput);
            }
        }
        Ok([picture, sound])
    }

    fn package(&self) -> Result<DashPlan<()>, ErrorKind> {
        let [picture, sound] = self.tracks()?;
        let audio = sound.as_ref().map(AacTrack::for_dash).transpose()?;
        let priming = audio.as_ref().map(|a| Span::new(a.before, a.lane.clock()));
        let container = Container::Mp4 {
            fragments: Some(self.interval),
        };

        // Keep the two sets of segment lengths alive only while producing
        // the manifest. The plans already retain the exact boundaries.
        let video_parts;
        let audio_first;
        let video = if let Some(selection) = picture {
            let samples = selection.dash_samples(priming)?;
            audio_first = samples.audio_first;
            let (media, mut layout) =
                Plan::movie(&selection, container, Finish::dash(samples.shift))?;
            let (video, offset) = media.dash_video(&mut layout, samples.count)?;
            let span = layout.media.last().ok_or(dash::Error::Empty)?.end;
            video_parts = parts(&mut layout, self.interval, span, 0);
            let vod = dash::Vod::new(video, span.clock.ticks_per_second(), offset, &video_parts)?;
            let track = DashTrack {
                kind: Kind::Video,
                media,
                layout,
                first: offset,
                offset,
                span,
                bandwidth: vod.bandwidth,
            };
            Some((track, vod))
        } else {
            audio_first = audio
                .as_ref()
                .ok_or(ErrorKind::DashInput)?
                .first_audio_tick()?;
            None
        };

        let audio_parts;
        let audio = if let (Some(selection), Some(audio)) = (sound, audio) {
            let previous = audio
                .lane
                .packets()
                .next()
                .and_then(|p| p.dts)
                .ok_or(ErrorKind::DashAudio)?;
            let shift = i64::try_from(audio_first)
                .ok()
                .and_then(|t| t.checked_sub(previous))
                .ok_or(ErrorKind::TimeRange)?;
            let (media, mut layout) = Plan::movie(&selection, container, Finish::dash(shift))?;
            media.dash_audio(&mut layout, &audio, audio_first)?;
            let span = audio.audible();
            audio_parts = parts(&mut layout, self.interval, span, audio.before);
            let offset = audio_first
                .checked_add(audio.before)
                .ok_or(ErrorKind::TimeRange)?;
            let aac = dash::Aac::new(
                span.clock.ticks_per_second(),
                audio.channels(),
                audio_first,
                offset,
                span.ticks,
                &audio_parts,
            )?;
            let track = DashTrack {
                kind: Kind::Audio,
                media,
                layout,
                first: audio_first,
                offset,
                span,
                bandwidth: aac.bandwidth,
            };
            Some((track, aac))
        } else {
            None
        };

        let (primary, secondary, duration, manifest) = match (video, audio) {
            (Some((track, vod)), Some((sound, aac))) => {
                let both = vod.with_audio(&aac)?;
                (
                    track,
                    Some(Box::new(sound)),
                    both.duration(),
                    both.to_string(),
                )
            }
            (Some((track, vod)), None) => (track, None, vod.duration, vod.to_string()),
            (None, Some((track, aac))) => (track, None, aac.duration, aac.to_string()),
            (None, None) => return Err(ErrorKind::DashInput),
        };
        Ok(DashPlan {
            directory: (),
            primary,
            secondary,
            duration,
            manifest,
        })
    }
}

fn parts(layout: &mut Segments, minimum: Duration, span: Span, priming: u64) -> Vec<dash::Segment> {
    join_short_fragments(layout, minimum, span.clock.ticks_per_second(), priming);
    let mut start = 0;
    layout
        .media
        .iter()
        .map(|segment| {
            let duration = segment.end.ticks - start;
            start = segment.end.ticks;
            dash::Segment {
                duration,
                bytes: segment.bytes.end - segment.bytes.start,
            }
        })
        .collect()
}

/// The MP4 index may have to split a fragment early to bound its tables
/// or data offsets. Keep those internal boundaries out of the MPD until
/// the requested duration has elapsed. The final file can be shorter.
fn join_short_fragments(layout: &mut Segments, minimum: Duration, scale: u32, priming: u64) {
    let ticks = (minimum.as_nanos() * u128::from(scale)).div_ceil(1_000_000_000);
    let mut start = 0;
    layout.media.dedup_by(|next, current| {
        if current.end.ticks > priming && u128::from(current.end.ticks - start) >= ticks {
            start = current.end.ticks;
            return false;
        }
        current.bytes.end = next.bytes.end;
        current.end = next.end;
        true
    });
}

/// One independently downloadable DASH representation. The unedited
/// track clock and the playback interval are available separately.
#[derive(Clone, Debug)]
pub struct DashTrack {
    /// Determines the representation's file names.
    kind: Kind,

    /// The complete virtual MP4, before splitting it into individual files.
    media: Plan<Container>,

    /// Byte ranges and cumulative coded durations on the track clock.
    layout: Segments,

    /// First timestamp in the segment timeline.
    first: u64,

    /// Timestamp mapping to the beginning of the Period.
    offset: u64,

    /// Exact visible or audible interval before clipping the Period.
    span: Span,

    /// Required bits per second with the advertised initial buffer.
    bandwidth: u32,
}

impl DashTrack {
    /// Video files start with `init.mp4`, followed by `1.m4s`, `2.m4s`
    /// and so on. Audio uses `audio-init.mp4`, `audio-1.m4s`, etc.
    #[must_use]
    pub const fn media(&self) -> &Plan<Container> {
        &self.media
    }

    /// Ranges in [the concatenated MP4](Self::media). Segment ends count
    /// ticks from [the first timestamp](Self::first_timestamp), including
    /// coded priming and any final samples omitted by the MPD.
    #[must_use]
    pub const fn segments(&self) -> &Segments {
        &self.layout
    }

    /// First `S@t` in the MPD, on the track clock. Subtract this from
    /// [the presentation offset](Self::presentation_time_offset) for
    /// the number of priming samples at the start of the audio.
    #[must_use]
    pub const fn first_timestamp(&self) -> u64 {
        self.first
    }

    /// Timestamp of the first visible picture or audible sample. The
    /// MPD maps it to zero. The fragmented MP4 has no edit list.
    #[must_use]
    pub const fn presentation_time_offset(&self) -> u64 {
        self.offset
    }

    /// Exact audible or visible length before sharing a Period. The final
    /// picture or audio frame can play for less than its full duration.
    #[must_use]
    pub const fn playback_span(&self) -> Span {
        self.span
    }

    /// Declared representation bandwidth in bits per second.
    #[must_use]
    pub const fn bandwidth(&self) -> u32 {
        self.bandwidth
    }

    fn prefix(&self) -> &'static str {
        if self.kind == Kind::Audio {
            "audio-"
        } else {
            ""
        }
    }

    fn write_at<W: Write>(
        &self,
        directory: &Path,
        create: &mut impl FnMut(&str) -> io::Result<W>,
    ) -> Result<(), Error> {
        let mut files = Files::new(&self.layout, self.prefix(), create);
        self.media
            .copy(&mut files, directory)
            .map_err(|mut error| {
                if error.action == Action::Write {
                    error.path = directory.join(files.target());
                    if let Some(interrupted) = files.interrupted.take() {
                        error.kind = ErrorKind::Io(interrupted);
                    }
                }
                error
            })?;
        files
            .finish()
            .map_err(|e| Error::new(Action::Write, directory, e))
    }

    fn describe(&self, f: &mut fmt::Formatter<'_>, with_audio: bool) -> fmt::Result {
        let n = self.layout.media.len();
        let plural = if n == 1 { "" } else { "s" };
        let (label, name) = if self.kind == Kind::Audio {
            ("audio", "coded audio")
        } else if with_audio {
            ("video", "coded video")
        } else {
            ("DASH on demand", "combined media")
        };
        writeln!(
            f,
            "  {label}, {}init.mp4 and {n} media segment{plural}, {} bit/s",
            self.prefix(),
            self.bandwidth
        )?;
        if self.kind == Kind::Audio {
            writeln!(
                f,
                "  {} priming samples, {} audible samples per channel in the source",
                self.offset - self.first,
                self.span.ticks
            )?;
        }
        self.media.describe_as(f, name)
    }
}

/// A checked static MPD and one or two tracks. A plan returned by
/// [`Dash::prepare`] has no destination yet. Use [`DashPlan::named`]
/// to choose a directory.
#[derive(Clone, Debug)]
#[must_use = "nothing is written until run or write"]
pub struct DashPlan<To = PathBuf> {
    /// Where to publish the directory, or `()` until named.
    directory: To,

    /// Video if present, otherwise the audio track.
    primary: DashTrack,

    /// Audio accompanying the video, if selected.
    secondary: Option<Box<DashTrack>>,

    /// Period length as written to the MPD.
    duration: Duration,

    /// The complete static MPD, encoded as UTF-8.
    manifest: String,
}

impl<To> DashPlan<To> {
    /// The selected AVC representation, if any.
    pub fn video(&self) -> Option<&DashTrack> {
        (self.primary.kind == Kind::Video).then_some(&self.primary)
    }

    /// The selected AAC representation, if any.
    pub fn audio(&self) -> Option<&DashTrack> {
        if self.primary.kind == Kind::Audio {
            Some(&self.primary)
        } else {
            self.secondary.as_deref()
        }
    }

    /// Duration of the shared Period, rounded down to nanoseconds.
    pub const fn duration(&self) -> Duration {
        self.duration
    }

    /// The video copy plan, or audio for audio-only output.
    pub const fn media(&self) -> &Plan<Container> {
        self.primary.media()
    }

    /// Video segment boundaries, or audio for audio-only output.
    /// See [`DashTrack::segments`] for the time origin.
    pub const fn segments(&self) -> &Segments {
        self.primary.segments()
    }

    /// Video presentation offset, or audio for audio-only output.
    pub const fn presentation_time_offset(&self) -> u64 {
        self.primary.presentation_time_offset()
    }

    /// Video bandwidth, or audio for audio-only output. With both tracks
    /// selected use [`Self::audio`] for the additional audio bandwidth.
    pub const fn bandwidth(&self) -> u32 {
        self.primary.bandwidth()
    }

    /// Contents of `index.mpd`.
    pub fn manifest(&self) -> &str {
        &self.manifest
    }

    /// Open one writer at a time for each track's [files](DashTrack::media),
    /// video first, then `index.mpd`. Each writer is flushed and dropped before opening
    /// the next. The caller controls storage and cleanup on failure.
    ///
    /// # Errors
    /// If reading or creating a file, writing, flushing or the source
    /// identity check fails. Earlier writes can already be visible.
    pub fn write<W: Write>(&self, create: impl FnMut(&str) -> io::Result<W>) -> Result<(), Error> {
        self.write_at(Path::new(""), create)
    }

    fn write_at<W: Write>(
        &self,
        directory: &Path,
        mut create: impl FnMut(&str) -> io::Result<W>,
    ) -> Result<(), Error> {
        self.primary.write_at(directory, &mut create)?;
        if let Some(audio) = &self.secondary {
            audio.write_at(directory, &mut create)?;
        }

        // Make the manifest available only after the last media writer
        // closed and the source passed the final copy check.
        let writing = |e| Error::new(Action::Write, &directory.join(MANIFEST), e);
        let mut manifest = create(MANIFEST).map_err(writing)?;
        manifest
            .write_all(self.manifest.as_bytes())
            .map_err(writing)?;
        manifest.flush().map_err(writing)?;
        drop(manifest);
        let from = &self.primary.media.from;
        from.check_path()
            .map_err(|kind| Error::new(Action::Copy, from.name(), kind))
    }

    fn describe(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let with_audio = self.audio().is_some();
        if with_audio {
            writeln!(f, "  DASH on demand, {} playback", Time(self.duration))?;
        }
        self.primary.describe(f, with_audio)?;
        if let Some(audio) = &self.secondary {
            audio.describe(f, true)?;
        }
        Ok(())
    }
}

impl DashPlan<()> {
    /// Choose a directory for the previously prepared files.
    ///
    /// # Errors
    /// If [`DashPlan::check_directory`] fails.
    pub fn named(self, directory: impl AsRef<Path>) -> Result<DashPlan, Error> {
        let directory = directory.as_ref();
        DashPlan::check_directory(directory)?;
        Ok(self.at(directory))
    }

    fn at(self, directory: &Path) -> DashPlan {
        DashPlan {
            directory: directory.components().as_path().to_path_buf(),
            primary: self.primary,
            secondary: self.secondary,
            duration: self.duration,
            manifest: self.manifest,
        }
    }
}

impl DashPlan {
    /// Whether the target supports publishing a complete directory
    /// without replacement. The filesystem must support this too.
    pub const DIRECTORY_OUTPUT: bool = super::CAN_PUBLISH;

    /// Destination selected by [`Dash::plan`] or [`DashPlan::named`].
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Check the destination without reserving it or testing write access.
    ///
    /// # Errors
    /// If anything exists at the path, the parent is missing or the
    /// destination cannot be checked.
    pub fn check_directory(directory: impl AsRef<Path>) -> Result<(), Error> {
        super::check_directory(directory.as_ref())
    }

    /// Stage all files next to the destination and publish the complete
    /// directory with one exclusive rename. Use a parent directory that
    /// other processes cannot rename or write to during the operation.
    ///
    /// # Errors
    /// If the source changed, reading or writing failed, the destination
    /// was taken or an exclusive rename is unsupported.
    pub fn run(&self) -> Result<(), Error> {
        super::stage(&self.directory, |package| {
            self.write_at(&self.directory, |name| File::create_new(package.join(name)))
        })
    }
}

impl fmt::Display for DashPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = self.directory.join(MANIFEST);
        write!(f, "{}", Plain(&path.to_string_lossy()))?;
        self.describe(f)
    }
}

impl fmt::Display for DashPlan<()> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(MANIFEST)?;
        self.describe(f)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use media_types::{Clock, Segment, Segments, Span};

    use super::join_short_fragments;

    #[test]
    fn forced_splits_do_not_shorten_the_next_dash_file() {
        let mut layout = Segments::default();
        layout.initialization = 0..100;
        let segment =
            |bytes, ticks| Segment::new(bytes, Span::new(ticks, Clock::per_second(30_000)));
        layout.media = (1..=5)
            .map(|i| segment(i * 100..(i + 1) * 100, i * 1001))
            .collect();
        join_short_fragments(&mut layout, Duration::from_nanos(33_366_667), 30_000, 0);
        assert_eq!(
            layout.media,
            [
                segment(100..300, 2002),
                segment(300..500, 4004),
                segment(500..600, 5005),
            ]
        );
        join_short_fragments(&mut layout, Duration::MAX, 30_000, 0);
        assert_eq!(layout.media, [segment(100..600, 5005)]);
        assert_eq!(layout.initialization, 0..100);
    }
}
