//! Package MP4 audio and video as a static DASH presentation.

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

/// Write a DASH manifest and numbered media segments in a new directory
///
/// Copy a complete MP4 with one H.264 (avc1) video, one AAC-LC audio track
/// or both. Use --video or --audio to keep just one kind. For multiple
/// tracks of the same kind, use --track once per track to keep. Video
/// needs square pixels and a constant frame rate. Audio must be mono or
/// stereo at 44.1 or 48 kHz. Serve the entire directory with index.mpd.
#[derive(Args)]
pub(crate) struct Dash {
    /// The MP4 to read, or - for one that comes through a pipe
    #[arg(value_parser = Place::parser())]
    file: Place,

    /// A new directory for the complete presentation
    #[arg(value_parser = Place::parser())]
    directory: Place,

    #[command(flatten)]
    tracks: Tracks,

    /// Minimum time between segment starts. Zero tries each video keyframe and uses one second for audio
    #[arg(long, value_name = "TIME", value_parser = parse_time, default_value = "6")]
    segment_duration: Duration,

    /// Check the presentation and show the plan without creating the directory
    #[arg(long, display_order = 1000)]
    plan: bool,

    /// Include the manifest, segment boundaries and input digest in a JSON plan. Both paths must be named
    #[arg(long, requires = "plan", display_order = 1001)]
    json: bool,
}

/// Select a single track of each requested kind.
#[derive(Args)]
struct Tracks {
    /// Keep just the video when it is the only video track
    #[arg(long, group = "tracks")]
    video: bool,

    /// Keep just the audio when it is the only audio track
    #[arg(long, group = "tracks")]
    audio: bool,

    /// Keep the track number from inspect. Repeat once for a companion track
    #[arg(long, value_name = "NUMBER", group = "tracks")]
    track: Vec<u32>,
}

impl Dash {
    pub(crate) fn request(&self) -> Result<Option<Request>, Box<dyn Error>> {
        self.json
            .then(|| {
                Request::new(
                    &self.file,
                    &self.directory,
                    Task::Dash {
                        tracks: Selection::new(
                            self.tracks.audio,
                            self.tracks.video,
                            false,
                            &self.tracks.track,
                        ),
                        segment_duration: self.segment_duration,
                    },
                )
            })
            .transpose()
    }

    pub(crate) fn run(&self, out: &mut Output<'_>) -> Result<(), Box<dyn Error>> {
        if !self.tracks.track.is_empty() {
            Selection::check_dash_numbers(&self.tracks.track)?;
        }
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
        let dash = if self.tracks.video {
            source.only(Kind::Video).dash()
        } else if self.tracks.audio {
            source.only(Kind::Audio).dash()
        } else if self.tracks.track.is_empty() {
            source.dash()
        } else {
            source.keep(self.tracks.track.iter().copied()).dash()
        }
        .segment_duration(self.segment_duration);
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
            || !self.tracks.track.is_empty()
            || self.tracks.audio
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
        } else if !self.tracks.video && source.tracks().len() > 1 {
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
