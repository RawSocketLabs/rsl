//! Package a single on-demand HLS presentation.

use std::collections::BTreeSet;
use std::error::Error;
use std::time::Duration;

use clap::Args;
use media::{Caveat, Codec, ErrorKind, HlsPlan, Kind, Source, Stored};

use crate::cut::{Time, parse_time};
use crate::document::{Output, Request, Selection as TracksToSave, Task};
use crate::files::{Files, Place};
use crate::with_causes;

/// Make an HLS playlist and one media file in a new directory
///
/// Copies one video track, one audio track or both without re-encoding. A cut
/// can start at an earlier keyframe. Serve index.m3u8 and media.mp4 (or
/// media.ts with --mpeg-ts) together with byte-range support. The player
/// must support the codecs.
#[derive(Args)]
pub(crate) struct Hls {
    /// The file to read, or - for one that comes through a pipe
    #[arg(value_parser = Place::parser())]
    file: Place,

    /// A new directory for index.m3u8 and media.mp4 or media.ts
    #[arg(value_parser = Place::parser())]
    directory: Place,

    #[command(flatten)]
    time: Time,

    /// Use MPEG-TS for one uncut H.264 (avc1) video from MP4 or MOV. Needs temporary disk space even with --plan
    #[arg(long, conflicts_with_all = ["from", "to", "audio"])]
    mpeg_ts: bool,

    /// Look for a keyframe after this much time. Defaults to 6 seconds. Zero tries every keyframe
    #[arg(long, value_name = "TIME", value_parser = parse_time)]
    segment_duration: Option<Duration>,

    #[command(flatten)]
    tracks: Tracks,

    /// Show the plan without creating the directory
    #[arg(long, display_order = 1000)]
    plan: bool,

    /// Print a JSON plan with a digest of the input. Both paths must be named
    #[arg(long, requires = "plan", display_order = 1001)]
    json: bool,
}

/// Which tracks to copy into the one media playlist.
#[derive(Args)]
struct Tracks {
    /// Keep only the track with this number. Repeat to keep several
    #[arg(long, value_name = "NUMBER", group = "tracks")]
    track: Vec<u32>,

    /// Keep audio alone
    #[arg(long, group = "tracks")]
    audio: bool,

    /// Keep only video
    #[arg(long, group = "tracks")]
    video: bool,
}

impl Hls {
    pub(crate) fn request(&self) -> Result<Option<Request>, Box<dyn Error>> {
        self.json
            .then(|| {
                Request::new(
                    &self.file,
                    &self.directory,
                    Task::Hls {
                        time: self.time,
                        tracks: TracksToSave::new(
                            self.tracks.audio,
                            self.tracks.video,
                            false,
                            &self.tracks.track,
                        ),
                        segment_duration: self.segment_duration.unwrap_or(Duration::from_secs(6)),
                        mpeg_ts: self.mpeg_ts,
                    },
                )
            })
            .transpose()
    }

    pub(crate) fn run(&self, out: &mut Output<'_>) -> Result<(), Box<dyn Error>> {
        let range = self.time.range()?;
        let Place::Path(directory) = &self.directory else {
            return Err(Files::wrong(if self.mpeg_ts {
                "HLS needs a new directory for index.m3u8 and media.ts"
            } else {
                "HLS needs a new directory for index.m3u8 and media.mp4"
            }));
        };
        if self.mpeg_ts && self.tracks.track.len() > 1 {
            return Err(Files::wrong(
                "MPEG-TS needs --video or one --track with H.264 video",
            ));
        }
        if self.tracks.track.iter().collect::<BTreeSet<_>>().len() > 2 {
            return Err(Files::wrong(
                "choose at most one video and one audio track for HLS",
            ));
        }
        HlsPlan::check_directory(directory)?;
        if !self.plan && !HlsPlan::DIRECTORY_OUTPUT {
            return Err(
                "this platform cannot publish an HLS directory. Use --plan to inspect it".into(),
            );
        }
        let source = self.file.open_tracks(self.directory.folder())?;
        let part = source.range(range);
        let selection = if self.tracks.audio {
            part.only(Kind::Audio)
        } else if self.tracks.video {
            part.only(Kind::Video)
        } else if self.tracks.track.is_empty() {
            part
        } else {
            part.keep(self.tracks.track.iter().copied())
        };
        let mut hls = selection.hls();
        if self.mpeg_ts {
            hls = hls.mpeg_ts();
        }
        if let Some(length) = self.segment_duration {
            hls = hls.segment_duration(length);
        }
        let plan = hls
            .plan(directory)
            .map_err(|error| self.advice(&source, error))?;
        if out.check(&source, &plan, None)? {
            return Ok(());
        }
        if !self.plan {
            if matches!(self.file, Place::Pipe) && plan.media().caveats().contains(&Caveat::Damaged)
            {
                return Err(
                    "what was piped in is damaged or ended too early to publish as HLS".into(),
                );
            }
            plan.run()?;
        }
        write!(out.text, "{plan}")?;
        Ok(())
    }

    /// Suggest a track number only when narrowing this selection can help.
    fn ambiguous_avc(&self, source: &Source) -> bool {
        if !self.tracks.track.is_empty() || !matches!(source.stored(), Stored::Mp4(_)) {
            return false;
        }
        let mut selected = source
            .tracks()
            .iter()
            .filter(|t| !self.tracks.video || t.kind == Kind::Video);
        selected.clone().nth(1).is_some()
            && selected
                .any(|t| t.kind == Kind::Video && t.setups.iter().any(|s| s.codec == Codec::H264))
    }

    fn advice(&self, source: &Source, error: media::Error) -> Box<dyn Error> {
        match error.kind {
            ErrorKind::TransportInput if self.ambiguous_avc(source) => format!(
                "{}. Use --track and the number of one H.264 video track",
                with_causes(&error)
            ).into(),
            ErrorKind::SeveralTracks(_) if self.tracks.audio => format!(
                "{}. Replace --audio with --track and the number of one audio track",
                with_causes(&error)
            ).into(),
            ErrorKind::HlsVideos(_) if self.tracks.video => format!(
                "{}. Replace --video with --track and the number of one video track",
                with_causes(&error)
            ).into(),
            ErrorKind::SeveralTracks(_) => format!(
                "{}. Use --track for the audio you want. To include video, repeat --track with its number",
                with_causes(&error)
            )
            .into(),
            ErrorKind::HlsVideos(_) | ErrorKind::HlsTrack(_) => {
                format!("{}. Choose tracks with --track", with_causes(&error)).into()
            }
            _ => error.into(),
        }
    }
}
