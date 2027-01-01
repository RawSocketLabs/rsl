//! One static MPD and separate, independently addressable MP4 fragments.

mod files;

use std::fmt;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use media_types::Segments;

use self::files::Files;
use crate::show::Plain;
use crate::splice::Finish;
use crate::{Action, Container, Error, ErrorKind, Plan, Selection};

const MANIFEST: &str = "index.mpd";

/// Package one complete progressive H.264 video track from an MP4 as
/// on-demand MPEG-DASH. Select a constant-rate, square-pixel `avc1` track
/// with a single setup. Audio, ranges and changes of playback speed are
/// unsupported. The files contain the original compressed pictures.
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # std::env::set_current_dir("tests/clips")?;
/// # let folder = tempfile::tempdir()?;
/// # let directory = folder.path().join("stream");
/// use std::time::Duration;
/// use media::Kind;
///
/// let movie = media::open("talk.mp4")?;
/// let plan = movie.only(Kind::Video).dash()
///     .segment_duration(Duration::from_secs(1))
///     .plan(&directory)?;
/// assert_eq!(plan.segments().media.len(), 2);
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
    /// The selected video and its source.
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
    /// is six seconds. Zero tries every sync sample. The last segment
    /// can be shorter.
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
    /// pictures at segment boundaries. Slice data is copied without decoding.
    ///
    /// # Errors
    /// If the selection cannot be copied in full, pictures or timing do
    /// not meet the restrictions above, the source changes or the segment
    /// timeline or bandwidth cannot be represented in the MPD.
    pub fn prepare(&self) -> Result<DashPlan<()>, Error> {
        self.package()
            .map_err(|kind| Error::new(Action::Copy, self.selection.source().origin().name(), kind))
    }

    fn package(&self) -> Result<DashPlan<()>, ErrorKind> {
        let count = self.selection.dash_samples()?;
        let container = Container::Mp4 {
            fragments: Some(self.interval),
        };
        let (media, mut layout) = Plan::movie(&self.selection, container, Finish::DASH_AVC)?;
        let (video, offset) = media.dash_video(&mut layout, count)?;
        let first = layout.media.first().ok_or(dash::Error::Empty)?;
        let scale = first.end.clock.ticks_per_second();
        join_short_fragments(&mut layout, self.interval, scale);
        let mut start = 0;
        let parts: Vec<_> = layout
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
            .collect();
        let vod = dash::Vod::new(video, scale, offset, &parts)?;
        Ok(DashPlan {
            directory: (),
            media,
            layout,
            offset,
            bandwidth: vod.bandwidth,
            manifest: vod.to_string(),
        })
    }
}

/// The MP4 index may have to split a fragment early to bound its tables
/// or data offsets. Keep those internal boundaries out of the MPD until
/// the requested duration has elapsed. The final file can be shorter.
fn join_short_fragments(layout: &mut Segments, minimum: Duration, scale: u32) {
    let ticks = (minimum.as_nanos() * u128::from(scale)).div_ceil(1_000_000_000);
    let mut start = 0;
    layout.media.dedup_by(|next, current| {
        if u128::from(current.end.ticks - start) >= ticks {
            start = current.end.ticks;
            return false;
        }
        current.bytes.end = next.bytes.end;
        current.end = next.end;
        true
    });
}

/// A checked DASH presentation with a manifest, initialization file and
/// numbered media segments. A plan returned by [`Dash::prepare`] has no
/// destination yet. Use [`DashPlan::named`] to choose a directory.
#[derive(Clone, Debug)]
#[must_use = "nothing is written until run or write"]
pub struct DashPlan<To = PathBuf> {
    /// Where to publish the directory, or `()` until named.
    directory: To,

    /// The complete virtual MP4, before splitting it into individual files.
    media: Plan<Container>,

    /// Ranges in the virtual MP4 and times since the start of playback.
    layout: Segments,

    /// Time of the first displayed picture on the unedited media clock.
    offset: u64,

    /// Peak per-segment bit rate.
    bandwidth: u32,

    /// The complete static MPD, encoded as UTF-8.
    manifest: String,
}

impl<To> DashPlan<To> {
    /// The complete fragmented MP4 copy plan. Its bytes are `init.mp4`,
    /// `1.m4s`, `2.m4s` and so on, concatenated in that order.
    pub const fn media(&self) -> &Plan<Container> {
        &self.media
    }

    /// Byte ranges within [`Self::media`] and exact cumulative playback
    /// times from zero on the video track clock.
    pub const fn segments(&self) -> &Segments {
        &self.layout
    }

    /// Add this many track ticks to a playback time to get the
    /// corresponding time on the MPD segment timeline. The MPD alone
    /// accounts for picture reordering delay. The MP4 contains no edits.
    pub const fn presentation_time_offset(&self) -> u64 {
        self.offset
    }

    /// Declared representation bandwidth in bits per second.
    pub const fn bandwidth(&self) -> u32 {
        self.bandwidth
    }

    /// Contents of `index.mpd`.
    pub fn manifest(&self) -> &str {
        &self.manifest
    }

    /// Open one writer at a time for `init.mp4`, each numbered `.m4s` file,
    /// then `index.mpd`. Each writer is flushed and dropped before opening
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
        let mut files = Files::new(&self.layout, &mut create);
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
            .map_err(|e| Error::new(Action::Write, directory, e))?;

        // Make the manifest available only after the last media writer
        // closed and the source passed the final copy check.
        let writing = |e| Error::new(Action::Write, &directory.join(MANIFEST), e);
        let mut manifest = create(MANIFEST).map_err(writing)?;
        manifest
            .write_all(self.manifest.as_bytes())
            .map_err(writing)?;
        manifest.flush().map_err(writing)?;
        drop(manifest);
        let from = &self.media.from;
        from.check_path()
            .map_err(|kind| Error::new(Action::Copy, from.name(), kind))
    }

    fn describe(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.layout.media.len();
        let plural = if n == 1 { "" } else { "s" };
        writeln!(
            f,
            "  DASH on demand, init.mp4 and {n} media segment{plural}, {} bit/s",
            self.bandwidth
        )?;
        self.media.describe_as(f, "combined media")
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
            media: self.media,
            layout: self.layout,
            offset: self.offset,
            manifest: self.manifest,
            bandwidth: self.bandwidth,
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
        join_short_fragments(&mut layout, Duration::from_nanos(33_366_667), 30_000);
        assert_eq!(
            layout.media,
            [
                segment(100..300, 2002),
                segment(300..500, 4004),
                segment(500..600, 5005),
            ]
        );
        join_short_fragments(&mut layout, Duration::MAX, 30_000);
        assert_eq!(layout.media, [segment(100..600, 5005)]);
        assert_eq!(layout.initialization, 0..100);
    }
}
