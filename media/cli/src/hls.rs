//! Package a single on-demand HLS presentation.

use std::collections::BTreeSet;
use std::error::Error;
use std::io::Write;
use std::time::Duration;

use clap::Args;
use media::{Caveat, ErrorKind, HlsPlan, Kind};

use crate::cut::{Time, parse_time};
use crate::files::{Files, Place};
use crate::with_causes;

/// Make an HLS playlist and a fragmented MP4 in a new directory
///
/// Copies one video track, one audio track or both without re-encoding. A cut
/// can start at an earlier keyframe. Serve index.m3u8 and media.mp4
/// together with byte-range support. The player must support the codecs.
#[derive(Args)]
pub(crate) struct Hls {
    /// The file to read, or - for one that comes through a pipe
    #[arg(value_parser = Place::parser())]
    file: Place,

    /// A new directory for index.m3u8 and media.mp4
    #[arg(value_parser = Place::parser())]
    directory: Place,

    #[command(flatten)]
    time: Time,

    /// Look for a keyframe after this much time. Defaults to 6 seconds. Zero tries every keyframe
    #[arg(long, value_name = "TIME", value_parser = parse_time)]
    segment_duration: Option<Duration>,

    /// Keep only the track with this number. Repeat to keep several
    #[arg(long, value_name = "NUMBER", group = "tracks")]
    track: Vec<u32>,

    /// Keep audio alone
    #[arg(long, group = "tracks")]
    audio: bool,

    /// Keep only video
    #[arg(long, group = "tracks")]
    video: bool,

    /// Show the plan without creating the directory
    #[arg(long, display_order = 1000)]
    plan: bool,
}

impl Hls {
    pub(crate) fn run(&self, out: &mut impl Write) -> Result<(), Box<dyn Error>> {
        let range = self.time.range()?;
        let Place::Path(directory) = &self.directory else {
            return Err(Files::wrong(
                "HLS needs a new directory for index.m3u8 and media.mp4",
            ));
        };
        if self.track.iter().collect::<BTreeSet<_>>().len() > 2 {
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
        let selection = if self.audio {
            part.only(Kind::Audio)
        } else if self.video {
            part.only(Kind::Video)
        } else if self.track.is_empty() {
            part
        } else {
            part.keep(self.track.iter().copied())
        };
        let mut hls = selection.hls();
        if let Some(length) = self.segment_duration {
            hls = hls.segment_duration(length);
        }
        let plan = hls.plan(directory).map_err(|error| self.advice(error))?;
        if !self.plan {
            if matches!(self.file, Place::Pipe) && plan.media().caveats().contains(&Caveat::Damaged)
            {
                return Err(
                    "what was piped in is damaged or ended too early to publish as HLS".into(),
                );
            }
            plan.run()?;
        }
        write!(out, "{plan}")?;
        Ok(())
    }

    fn advice(&self, error: media::Error) -> Box<dyn Error> {
        match error.kind {
            ErrorKind::SeveralTracks(_) if self.audio => format!(
                "{}. Replace --audio with --track and the number of one audio track",
                with_causes(&error)
            ).into(),
            ErrorKind::HlsVideos(_) if self.video => format!(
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
