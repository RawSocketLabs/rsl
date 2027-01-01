//! On-demand delivery of one selection as HLS or DASH.

mod dash;

pub use dash::{Dash, DashPlan, DashTrack};

use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use media_isobmff::Code;
use media_types::Segments;

use crate::new_file::NewFile;
use crate::splice::Finish;
use crate::{Action, Container, Error, ErrorKind, Kind, Plan, Selection, Stored};

const MP4: &str = "media.mp4";
const TRANSPORT: &str = "media.ts";
const PLAYLIST: &str = "index.m3u8";

/// Package a selection for HTTP Live Streaming without decoding it.
///
/// Start with [`Source::hls`](crate::Source::hls) or [`Selection::hls`].
/// By default, select at most one primary video track and one audio track. Either
/// alone works too. The same codecs and cut rules apply as for a copy to
/// fragmented MP4. A player must support those codecs and byte ranges.
/// Keyframes are those identified by the input. The playlist makes no
/// claim that segments decode independently. For a single AVC track you
/// can also choose [MPEG-TS](Self::mpeg_ts).
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # std::env::set_current_dir("tests/clips")?;
/// # let folder = tempfile::tempdir()?;
/// # let directory = folder.path().join("stream");
/// use std::time::Duration;
///
/// let movie = media::open("talk.mp4")?;
/// let plan = movie.hls().segment_duration(Duration::from_secs(2)).plan(&directory)?;
/// println!("{plan}");
/// # if media::HlsPlan::DIRECTORY_OUTPUT {
/// plan.run()?;
/// # assert_eq!(std::fs::read_to_string(directory.join("index.m3u8"))?, plan.playlist());
/// # }
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
#[must_use = "choose where to write the playlist with plan, or call prepare"]
pub struct Hls<'a> {
    /// Which tracks to copy and when to start and stop.
    selection: Selection<'a>,

    /// How long to wait before looking for the next segment boundary.
    interval: Duration,

    /// Use one continuous transport stream with in-band initialization.
    transport: bool,
}

impl<'a> Hls<'a> {
    pub(crate) fn new(selection: Selection<'a>) -> Self {
        Self {
            selection,
            interval: Duration::from_secs(6),
            transport: false,
        }
    }

    /// Look for a video keyframe after this much decode time, six seconds
    /// by default. Zero tries every keyframe. With audio only, use the
    /// next packet instead and take zero to mean one second. The last
    /// segment can be shorter. See [`HlsPlan::segments`] for the actual times.
    pub const fn segment_duration(mut self, at_least: Duration) -> Self {
        self.interval = at_least;
        self
    }

    /// Store one complete MP4 or `QuickTime` AVC video track in `media.ts`.
    /// The [transport copy rules](Container::MpegTs) apply. Preparing a plan
    /// needs temporary space for the entire stream. The output stays identical
    /// to a direct copy regardless of the requested segment duration.
    ///
    /// A range starts at the program tables before an IDR picture. If
    /// reordered pictures would cross a boundary, wait for the next IDR.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # std::env::set_current_dir("tests/clips")?;
    /// let movie = media::open("talk.mp4")?;
    /// let plan = movie.only(media::Kind::Video).hls().mpeg_ts().prepare()?;
    /// assert_eq!(plan.media_name(), "media.ts");
    /// assert_eq!(plan.segments().initialization, 0..0);
    /// # Ok(())
    /// # }
    /// ```
    pub const fn mpeg_ts(mut self) -> Self {
        self.transport = true;
        self
    }

    /// Plan a new directory containing `index.m3u8` and its media file.
    /// Planning leaves the destination untouched.
    ///
    /// # Errors
    /// If [`HlsPlan::check_directory`] or [`prepare`](Self::prepare) fails.
    pub fn plan(&self, directory: impl AsRef<Path>) -> Result<HlsPlan, Error> {
        let directory = directory.as_ref();
        HlsPlan::check_directory(directory)?;
        self.prepare()?.at(directory)
    }

    /// Get the playlist text, segment boundaries and media writer without
    /// choosing a directory. Write the [media](HlsPlan::media) under the
    /// [specified name](HlsPlan::media_name) before publishing the playlist.
    ///
    /// # Errors
    /// If the selection cannot be copied to the chosen container or has tracks
    /// beyond one primary video and one audio track. The tracks must share
    /// a representable movie clock and the first video sample must be a
    /// sync sample. [MPEG-TS](Self::mpeg_ts) requires a single uncut AVC track.
    /// Segment durations must be positive to the nanosecond.
    pub fn prepare(&self) -> Result<HlsPlan<Container>, Error> {
        let input = self.selection.source().origin().name();
        self.package()
            .map_err(|kind| Error::new(Action::Copy, input, kind))
    }

    fn package(&self) -> Result<HlsPlan<Container>, ErrorKind> {
        let (media, layout) = if self.transport {
            Plan::transport(&self.selection, Some(self.interval))?
        } else {
            self.fragmented()?
        };

        // Round cumulative boundaries just once. Rounding each interval
        // separately can leave a long playlist ahead of the media.
        let mut last = Duration::ZERO;
        let mut parts = Vec::with_capacity(layout.media.len());
        for segment in &layout.media {
            let end = segment.end.to_duration();
            let duration = end.checked_sub(last).ok_or(ErrorKind::TimeRange)?;
            parts.push(hls::Segment {
                bytes: segment.bytes.clone(),
                duration,
            });
            last = end;
        }
        let playlist = if self.transport {
            hls::Vod::mpeg_ts(TRANSPORT, &parts)?.to_string()
        } else {
            hls::Vod::new(MP4, layout.initialization.clone(), &parts)?.to_string()
        };
        Ok(HlsPlan {
            media,
            layout,
            playlist,
        })
    }

    fn fragmented(&self) -> Result<(Plan<Container>, Segments), ErrorKind> {
        let source = self.selection.source();
        let mut video = Vec::new();
        let mut audio = Vec::new();
        for track in self.selection.indices()? {
            match source.tracks()[track as usize].kind {
                Kind::Video => {
                    // An auxiliary picture track depends on its primary.
                    if let Stored::Mp4(movie) = source.stored()
                        && movie.tracks[track as usize].handler == Code::AUXV
                    {
                        return Err(ErrorKind::HlsTrack(track));
                    }
                    video.push(track);
                }
                Kind::Audio => audio.push(track),
                _ => return Err(ErrorKind::HlsTrack(track)),
            }
        }
        if video.len() > 1 {
            return Err(ErrorKind::HlsVideos(video));
        }

        // Multiple soundtracks need distinct renditions for players to
        // select them reliably. A single playlist has no rendition names.
        if audio.len() > 1 {
            return Err(ErrorKind::SeveralTracks(audio));
        }

        let to = Container::Mp4 {
            fragments: Some(self.interval),
        };
        Plan::movie(&self.selection, to, Finish::HLS)
    }
}

/// An on-demand media playlist and the exact file it addresses.
///
/// [`Hls::prepare`] leaves the destination open. [`Hls::plan`] chooses a
/// directory. In either case the copy plan includes the selected tracks,
/// any changes to the requested range and all warnings about the copy.
#[derive(Clone, Debug)]
#[must_use = "nothing is written until it is run"]
pub struct HlsPlan<To = PathBuf> {
    /// Plan for the complete file referenced by the playlist.
    media: Plan<To>,

    /// Byte offsets and cumulative end times on the file's clock.
    layout: Segments,

    /// Complete UTF-8 text including the trailing newline.
    playlist: String,
}

impl<To> HlsPlan<To> {
    /// The relative URI used in the playlist, `media.mp4` or `media.ts`.
    pub const fn media_name(&self) -> &'static str {
        match self.media.result().stored() {
            Stored::MpegTs(_) => TRANSPORT,
            _ => MP4,
        }
    }

    /// The copy plan for the entire [media file](Self::media_name).
    pub const fn media(&self) -> &Plan<To> {
        &self.media
    }

    /// The initialization range and each segment's range and exact end time.
    /// For MPEG-TS the initialization range is empty and times are in 90 kHz ticks.
    pub const fn segments(&self) -> &Segments {
        &self.layout
    }

    /// What will be written to `index.m3u8`.
    pub fn playlist(&self) -> &str {
        &self.playlist
    }
}

impl HlsPlan<Container> {
    /// Choose the directory in which to write the playlist and its media.
    ///
    /// # Errors
    /// If [`HlsPlan::check_directory`] fails.
    pub fn named(self, directory: impl AsRef<Path>) -> Result<HlsPlan, Error> {
        let directory = directory.as_ref();
        HlsPlan::check_directory(directory)?;
        self.at(directory)
    }

    fn at(self, directory: &Path) -> Result<HlsPlan, Error> {
        let path = directory.join(self.media_name());
        Ok(HlsPlan {
            media: self.media.named(path)?,
            layout: self.layout,
            playlist: self.playlist,
        })
    }
}

impl HlsPlan {
    /// Whether this target has an exclusive directory rename. The output
    /// filesystem must also support it. [`Hls::prepare`] works on all targets.
    pub const DIRECTORY_OUTPUT: bool = CAN_PUBLISH;

    /// Check a destination before reading the input, for example from a pipe.
    /// This does not reserve the name or test write access.
    ///
    /// # Errors
    /// If the parent is missing, the path cannot be checked, or anything
    /// already exists at that path, including an empty directory.
    pub fn check_directory(directory: impl AsRef<Path>) -> Result<(), Error> {
        check_directory(directory.as_ref())
    }

    /// Write both files in a temporary directory next to the destination,
    /// then publish the complete directory in one exclusive rename. Use a
    /// parent directory that other processes cannot rename or write to while
    /// this runs. Any existing destination, even an empty directory, is kept.
    ///
    /// # Errors
    /// If the source changed, the destination is taken, a write fails or
    /// the filesystem does not support publishing without replacement.
    /// [`Hls::prepare`] also allows writing to storage of your choice.
    pub fn run(&self) -> Result<(), Error> {
        let destination = self.media.result().origin().name();
        let directory = destination.parent().unwrap_or(Path::new("."));
        stage(directory, |package| {
            let write_playlist = || {
                let mut file = fs::File::create_new(package.join(PLAYLIST))?;
                file.write_all(self.playlist.as_bytes())
            };
            write_playlist()
                .map_err(|error| Error::new(Action::Write, &directory.join(PLAYLIST), error))?;
            // Finish the copy last so its final source check runs just
            // before publishing. Both files are closed before the rename.
            let media = fs::File::create_new(package.join(self.media_name()))
                .map_err(|error| Error::new(Action::Write, destination, error))?;
            self.media.copy(media, destination)
        })
    }
}

const CAN_PUBLISH: bool = cfg!(any(
    windows,
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    target_os = "redox"
));

fn check_directory(directory: &Path) -> Result<(), Error> {
    // Do not follow a dangling symlink just because the path
    // happened to end in a directory separator.
    let directory = directory.components().as_path();
    let writing = |kind| Error::new(Action::Write, directory, kind);
    if directory.as_os_str().is_empty() {
        return Err(writing(io::Error::from(io::ErrorKind::InvalidInput).into()));
    }
    NewFile::check_free(directory).map_err(writing)?;
    if let Some(parent) = directory
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
    {
        parent.metadata().map_err(|error| writing(error.into()))?;
    }
    Ok(())
}

/// Fill a private directory next to the destination, then publish it
/// in a single operation without replacing anything already there.
fn stage(directory: &Path, fill: impl FnOnce(&Path) -> Result<(), Error>) -> Result<(), Error> {
    check_directory(directory)?;
    let writing = |error: io::Error| Error::new(Action::Write, directory, error);
    if !CAN_PUBLISH {
        return Err(writing(io::ErrorKind::Unsupported.into()));
    }
    let parent = directory.parent().filter(|p| !p.as_os_str().is_empty());
    let mut builder = tempfile::Builder::new();
    builder.prefix(".rmedia-").rand_bytes(16);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let staging = builder
        .tempdir_in(parent.unwrap_or(Path::new(".")))
        .map_err(writing)?;

    // Keep the working directory private. Only the inner directory
    // moves, with the usual permissions for a new directory.
    let package = staging.path().join("package");
    fs::create_dir(&package).map_err(writing)?;
    fill(&package)?;
    publish(&package, directory).map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            Error::new(Action::Write, directory, ErrorKind::Exists)
        } else {
            writing(error)
        }
    })
}

/// The name can be taken at any point during the copy. A normal
/// rename would replace an existing empty directory on Unix.
#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    target_os = "redox"
))]
fn publish(package: &Path, directory: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use rustix::io::Errno;

    renameat_with(CWD, package, CWD, directory, RenameFlags::NOREPLACE).map_err(|error| match error
    {
        Errno::NOSYS | Errno::INVAL | Errno::OPNOTSUPP => io::ErrorKind::Unsupported.into(),
        _ => error.into(),
    })
}

#[cfg(windows)]
fn publish(package: &Path, directory: &Path) -> io::Result<()> {
    // MoveFileExW without MOVEFILE_REPLACE_EXISTING.
    tempfile::TempPath::try_from_path(package)?
        .persist_noclobber(directory)
        .map_err(|failed| failed.error)
}

#[cfg(not(any(
    windows,
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    target_os = "redox"
)))]
fn publish(_package: &Path, _directory: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

impl<To> fmt::Display for HlsPlan<To> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.layout.media.len();
        let plural = if count == 1 { "" } else { "s" };
        writeln!(
            f,
            "{PLAYLIST}  HLS on demand, {count} segment{plural} in {}",
            self.media_name()
        )?;
        self.media.fmt(f)
    }
}

#[cfg(all(
    test,
    any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        target_os = "redox"
    )
))]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn exclusive_rename_protects_a_late_directory_or_symlink() {
        let parent = tempfile::tempdir().unwrap();
        let package = parent.path().join("package");
        fs::create_dir(&package).unwrap();
        fs::write(package.join(MP4), b"complete").unwrap();
        let directory = parent.path().join("late");
        let link = parent.path().join("symlink");
        fs::create_dir(&directory).unwrap();
        symlink(&directory, &link).unwrap();
        for target in [&directory, &link] {
            let error = publish(&package, target).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
            assert_eq!(fs::read(package.join(MP4)).unwrap(), b"complete");
        }
        assert_eq!(fs::read_link(&link).unwrap(), directory);
    }
}
