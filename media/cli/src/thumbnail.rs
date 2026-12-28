//! `rmedia thumbnail`: a picture of a video.

use std::error::Error;
use std::io::Write;
use std::time::Duration;

use clap::Args;
use clap::value_parser;
use media::{Caveat, ErrorKind, Kind, Refusal};

use crate::cut::parse_time;
use crate::files::Files;
use crate::with_causes;

/// Make a picture of a video
///
/// So far this makes PNG files of H.264 video in MP4, QuickTime and Matroska files, and only of its keyframes: those that
/// can be decoded without others. The picture is turned and cropped as players show it, its pixels are square, and it is
/// never made larger.
///
/// Without --at it is the last keyframe within the first tenth of the video, as many start with something black.
#[derive(Args)]
#[expect(clippy::doc_markdown, reason = "people read it in a terminal")]
pub(crate) struct Thumbnail {
    #[command(flatten)]
    files: Files,

    /// Take the picture that is on at this time, as in 1:02:03.5, 1:30 or 90
    #[arg(long, value_name = "TIME", value_parser = parse_time)]
    at: Option<Duration>,

    /// If that is no keyframe, take the last one before it, or the first if there is none
    #[arg(long, requires = "at")]
    keyframe: bool,

    /// Make it at most this many pixels wide
    #[arg(long, value_name = "PIXELS", value_parser = value_parser!(u32).range(1..))]
    width: Option<u32>,

    /// Make it at most this many pixels high. With --width it fits into both
    #[arg(long, value_name = "PIXELS", value_parser = value_parser!(u32).range(1..))]
    height: Option<u32>,

    /// The track with this number, if there are several with video. `rmedia inspect` lists them
    #[arg(long, value_name = "NUMBER")]
    track: Option<u32>,
}

impl Thumbnail {
    pub(crate) fn run(&self, out: &mut impl Write) -> Result<(), Box<dyn Error>> {
        let image = self.files.image()?;
        let source = self.files.open()?;
        let mut shot = source.thumbnail();
        if let Some(time) = self.at {
            shot = shot.at(time);
        }
        if self.keyframe {
            shot = shot.keyframe();
        }
        if let Some(most) = self.width {
            shot = shot.width(most);
        }
        if let Some(most) = self.height {
            shot = shot.height(most);
        }
        if let Some(track) = self.track {
            shot = shot.track(track);
        }
        let new = shot.plan_as(image).map_err(Self::explain)?;
        let problem = Self::problem(new.caveats());
        self.files.finish(new, problem, out)
    }

    /// Says what to do about it, if that is an option of this command.
    fn explain(error: media::Error) -> Box<dyn Error> {
        let advice = match &error.kind {
            ErrorKind::SeveralVideos(_) => "Choose one with --track",
            ErrorKind::NotAKeyframe { .. } => "Take that with --keyframe",
            ErrorKind::NoTrackOf(Kind::Video) | ErrorKind::NoTrack(_) => {
                "rmedia inspect lists the tracks"
            }
            ErrorKind::NoPicture { reason, .. } => match reason {
                Refusal::NotThere { .. } => "Take the last keyframe before it with --keyframe",
                Refusal::NoPictures => "rmedia inspect lists the tracks",
                _ => return error.into(),
            },
            _ => return error.into(),
        };
        format!("{}. {advice}", with_causes(&error)).into()
    }

    /// Why this is not the picture that was asked for, if so.
    fn problem(caveats: &[Caveat]) -> Option<&'static str> {
        let is_broken = |caveat: &Caveat| matches!(caveat, Caveat::DamagedPicture { .. });
        let is_missing = |caveat: &Caveat| matches!(caveat, Caveat::MissingPicture { .. });
        if caveats.iter().any(is_broken) {
            Some("the picture is damaged in the source: the new file has the rest of it")
        } else if caveats.iter().any(is_missing) {
            Some("the picture for that time is missing in the source: the new file has another")
        } else {
            None
        }
    }
}
