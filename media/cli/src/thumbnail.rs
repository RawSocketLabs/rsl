//! `rmedia thumbnail`: a picture of a video, or a smaller copy of an image.

use std::error::Error;
use std::time::Duration;

use clap::Args;
use clap::value_parser;
use media::{Caveat, ErrorKind, Image, Kind, Refusal, Shown};

use crate::cut::parse_time;
use crate::document::{Output, Request, Task};
use crate::files::{AsImage, Files};
use crate::with_causes;

/// Make a picture of a video, or a smaller copy of an image
///
/// Takes a picture of AV1, H.264, H.265 (HEVC), VP9 or Motion JPEG video in MP4, QuickTime, Matroska or WebM files.
/// It also reads JPEG, PNG, AVIF and HEIC stills. The new file is PNG or JPEG, as its name says.
/// PNG keeps transparency from PNG images and VP9 video in WebM or Matroska. JPEG puts white behind the picture.
/// For PQ and HLG sources, use PNG to keep HDR in 16 bits.
/// The picture is turned and cropped as players show it, its pixels are square, and it is
/// never made larger. A photo is turned as the camera noted, and nothing else that is noted in it is copied.
///
/// Without --at the picture of a video is the last keyframe within the first tenth of the video, as many start with something black.
#[derive(Args)]
#[expect(clippy::doc_markdown, reason = "people read it in a terminal")]
pub(crate) struct Thumbnail {
    #[command(flatten)]
    files: Files,

    /// Take the picture that is on at this time, as in 1:02:03.5, 1:30 or 90
    #[arg(long, value_name = "TIME", value_parser = parse_time)]
    at: Option<Duration>,

    /// Take the last keyframe until then instead, or the first if there is none. This is usually quicker
    #[arg(long, requires = "at")]
    keyframe: bool,

    /// Make it at most this many pixels wide
    #[arg(long, value_name = "PIXELS", value_parser = value_parser!(u32).range(1..))]
    width: Option<u32>,

    /// Make it at most this many pixels high. With --width it fits into both
    #[arg(long, value_name = "PIXELS", value_parser = value_parser!(u32).range(1..))]
    height: Option<u32>,

    /// How close a JPEG file comes to the picture, from 1 to 100. Without this it is 90. For small pictures 75 is good
    /// enough, and the file is clearly smaller
    #[arg(long, value_name = "NUMBER", value_parser = value_parser!(u8).range(1..=100))]
    quality: Option<u8>,

    /// The track with this number, if there are several with video. `rmedia inspect` lists them
    #[arg(long, value_name = "NUMBER")]
    track: Option<u32>,

    #[command(flatten)]
    kind: AsImage,
}

impl Thumbnail {
    pub(crate) fn request(&self) -> Result<Option<Request>, Box<dyn Error>> {
        self.files.request(|| Task::Thumbnail {
            track: self.track,
            at: self.at,
            keyframe: self.keyframe,
            width: self.width,
            height: self.height,
            quality: self.quality,
        })
    }

    pub(crate) fn run(&self, out: &mut Output<'_>) -> Result<(), Box<dyn Error>> {
        let image = self.kind.image(&self.files)?;
        if self.quality.is_some() && image == Image::Png {
            return Err(Files::wrong(
                "--quality is only for JPEG files. A PNG file keeps every pixel as it is",
            ));
        }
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
        if let Some(quality) = self.quality {
            shot = shot.quality(quality);
        }
        if let Some(track) = self.track {
            shot = shot.track(track);
        }
        let is_image = !source.images().is_empty();
        let new = shot.plan_as(image);
        let new = new.map_err(|error| self.explain(error, is_image))?;
        let problem = Self::problem(new.shown(), new.caveats());
        self.files.finish(new, &source, problem, out)
    }

    /// Says what to do about it, if that is an option of this command.
    fn explain(&self, error: media::Error, is_image: bool) -> Box<dyn Error> {
        let advice = match &error.kind {
            ErrorKind::SeveralVideos(_) => "Choose one with --track",
            ErrorKind::NoKeyframe => "Leave out --keyframe to take any picture",
            ErrorKind::NoTimes if self.keyframe => "Leave out --at and --keyframe",
            ErrorKind::NoTimes => "Leave out --at",
            ErrorKind::NoTrack(_) if is_image => "It is an image: leave out --track",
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
    fn problem(shown: Shown, caveats: &[Caveat]) -> Option<&'static str> {
        let is_broken = |caveat: &Caveat| matches!(caveat, Caveat::DamagedPicture { .. });
        let is_missing = |caveat: &Caveat| matches!(caveat, Caveat::MissingPicture { .. });
        let is_damaged = caveats.iter().any(is_broken);
        if is_damaged && matches!(shown, Shown::Image) {
            Some("the image is damaged in the source")
        } else if is_damaged {
            Some("the picture is damaged in the source, or one that it depends on")
        } else if caveats.iter().any(is_missing) {
            Some("the picture for that time is missing in the source: the new file has another")
        } else {
            None
        }
    }
}
