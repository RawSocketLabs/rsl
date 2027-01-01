//! Package an MP4 video as a static DASH presentation.

use std::error::Error;
use std::time::Duration;

use clap::Args;
use media::media_isobmff::Code;
use media::media_types::Packing;
use media::{Codec, DashPlan, ErrorKind, Format, Kind, Source, Stored};

use crate::cut::parse_time;
use crate::document::{Output, Request, Selection, Task};
use crate::files::{Files, Place};
use crate::with_causes;

/// Write a DASH manifest and numbered video segments in a new directory
///
/// Copy one complete progressive H.264 (avc1) video from MP4. Use --video
/// to leave out sound. The track needs square pixels, a constant frame rate
/// and one configuration. Serve index.mpd, init.mp4 and the numbered .m4s
/// files together. Planning checks the picture headers and reads all video.
#[derive(Args)]
pub(crate) struct Dash {
    /// The MP4 to read, or - for one that comes through a pipe
    #[arg(value_parser = Place::parser())]
    file: Place,

    /// A new directory for the complete presentation
    #[arg(value_parser = Place::parser())]
    directory: Place,

    /// Keep just the video when it is the only video track
    #[arg(long, conflicts_with = "track")]
    video: bool,

    /// Choose a single video track by its number in inspect
    #[arg(long, value_name = "NUMBER")]
    track: Option<u32>,

    /// Look for a keyframe after this much time. Defaults to 6 seconds. Zero tries every keyframe
    #[arg(long, value_name = "TIME", value_parser = parse_time, default_value = "6")]
    segment_duration: Duration,

    /// Check the presentation and show the plan without creating the directory
    #[arg(long, display_order = 1000)]
    plan: bool,

    /// Include the manifest, segment boundaries and input digest in a JSON plan. Both paths must be named
    #[arg(long, requires = "plan", display_order = 1001)]
    json: bool,
}

impl Dash {
    pub(crate) fn request(&self) -> Result<Option<Request>, Box<dyn Error>> {
        self.json
            .then(|| {
                Request::new(
                    &self.file,
                    &self.directory,
                    Task::Dash {
                        tracks: Selection::new(false, self.video, false, self.track.as_slice()),
                        segment_duration: self.segment_duration,
                    },
                )
            })
            .transpose()
    }

    pub(crate) fn run(&self, out: &mut Output<'_>) -> Result<(), Box<dyn Error>> {
        let Place::Path(directory) = &self.directory else {
            return Err(Files::wrong(
                "DASH needs a new directory for index.mpd and its segments",
            ));
        };
        DashPlan::check_directory(directory)?;
        if !self.plan && !DashPlan::DIRECTORY_OUTPUT {
            return Err(
                "this platform cannot publish a DASH directory. Use --plan to inspect it".into(),
            );
        }
        let source = self.file.open_tracks(self.directory.folder())?;
        let mut dash = match self.track {
            Some(index) => source.keep([index]).dash(),
            None if self.video => source.only(Kind::Video).dash(),
            None => source.dash(),
        };
        dash = dash.segment_duration(self.segment_duration);
        let plan = dash
            .plan(directory)
            .map_err(|error| self.advice(&source, error))?;
        if out.check(&source, &plan, None)? {
            return Ok(());
        }
        if !self.plan {
            plan.run()?;
        }
        write!(out.text, "{plan}")?;
        Ok(())
    }

    fn advice(&self, source: &Source, error: media::Error) -> Box<dyn Error> {
        if !matches!(error.kind, ErrorKind::DashInput)
            || self.track.is_some()
            || !matches!(source.format(), Format::Mp4 { .. })
        {
            return error.into();
        }
        let Stored::Mp4(movie) = source.stored() else {
            return error.into();
        };
        let mut videos = source.tracks().iter().filter(|t| t.kind == Kind::Video);
        if !videos.clone().any(|track| {
            movie.tracks[track.index as usize].handler == Code::VIDE
                && matches!(track.setups.as_slice(), [setup]
                    if setup.codec == Codec::H264 && setup.stored_name == "avc1"
                        && setup.packing == Packing::Whole && !setup.external)
        }) {
            return error.into();
        }
        if videos.nth(1).is_some() {
            format!(
                "{}. Use --track and the number of one H.264 (avc1) video track",
                with_causes(&error)
            )
            .into()
        } else if !self.video && source.tracks().len() > 1 {
            format!(
                "{}. Use --video to keep only the picture",
                with_causes(&error)
            )
            .into()
        } else {
            error.into()
        }
    }
}
