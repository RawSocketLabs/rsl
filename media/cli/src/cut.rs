//! `rmedia cut`, `rmedia remux` and `rmedia extract`: new files from what is in others.

use std::error::Error;
use std::io::Write;
use std::iter;
use std::time::Duration;

use clap::{ArgGroup, Args};
use media::Kind;

use crate::files::Files;

/// Copy a stretch of time into a new file
///
/// Pictures and sound are copied as they are, so it is fast and loses nothing. The new file starts and ends
/// with the pictures that are on at these times. Frames from the keyframe before it are in the file too, and
/// players are told not to show them. Matroska and WebM files, and those with fragments, can't say that, so a
/// new one starts with that keyframe. What is printed says how much that is.
#[derive(Args)]
#[expect(clippy::doc_markdown, reason = "people read it in a terminal")]
pub(crate) struct Cut {
    #[command(flatten)]
    files: Files,

    /// When to start, as in 1:02:03.5, 1:30 or 90
    #[arg(long, value_name = "TIME", value_parser = parse_time)]
    from: Option<Duration>,

    /// When to end, also counted from the start of the source
    #[arg(long, value_name = "TIME", value_parser = parse_time, required_unless_present = "from")]
    to: Option<Duration>,
}

/// Copy everything into a new file that can play while it is still arriving
///
/// Its index comes first, and an MP4 file has no fragments unless you ask for them. Pictures and sound are
/// copied as they are. An MP4 file can become a Matroska file, and the other way round: name the new one .mkv
/// or .mp4.
#[derive(Args)]
pub(crate) struct Remux {
    #[command(flatten)]
    files: Files,
}

/// Copy some of the tracks into a new file
///
/// `rmedia inspect` lists them.
#[derive(Args)]
#[command(group = ArgGroup::new("tracks").required(true))]
pub(crate) struct Extract {
    #[command(flatten)]
    files: Files,

    /// All that are sound
    #[arg(long, group = "tracks")]
    audio: bool,

    /// All that are pictures
    #[arg(long, group = "tracks")]
    video: bool,

    /// All that are subtitles or other text
    #[arg(long, group = "tracks")]
    subtitles: bool,

    /// The one with this number. Can be given several times
    #[arg(long, value_name = "NUMBER", group = "tracks")]
    track: Vec<u32>,
}

impl Cut {
    pub(crate) fn run(&self, out: &mut impl Write) -> Result<(), Box<dyn Error>> {
        let from = self.from.unwrap_or_default();
        if self.to.is_some_and(|to| to <= from) {
            return Err(Files::wrong("--to has to be later than --from"));
        }
        let job = self.files.open()?;
        let part = match self.to {
            Some(to) => job.source.range(from..to),
            None => job.source.range(from..),
        };
        job.finish(&part, out)
    }
}

impl Remux {
    pub(crate) fn run(&self, out: &mut impl Write) -> Result<(), Box<dyn Error>> {
        let job = self.files.open()?;
        job.finish(&job.source.range(..), out)
    }
}

impl Extract {
    pub(crate) fn run(&self, out: &mut impl Write) -> Result<(), Box<dyn Error>> {
        let job = self.files.open()?;
        let part = if self.audio {
            job.source.only(Kind::Audio)
        } else if self.video {
            job.source.only(Kind::Video)
        } else if self.subtitles {
            job.source.only(Kind::Subtitle)
        } else {
            job.source.keep(self.track.iter().copied())
        };
        job.finish(&part, out)
    }
}

/// Reads seconds, or minutes or hours before them with a colon after each.
pub(crate) fn parse_time(text: &str) -> Result<Duration, &'static str> {
    let is_number =
        |text: &str| !text.is_empty() && text.bytes().all(|digit| digit.is_ascii_digit());
    let number = |text: &str| text.parse::<u64>().ok().filter(|_| is_number(text));
    let time = || {
        let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
        let mut parts = whole.split(':');
        let mut seconds = number(parts.next()?)?;
        for (place, part) in parts.enumerate() {
            let part = number(part).filter(|&part| part < 60 && place < 2)?;
            seconds = seconds.checked_mul(60)?.checked_add(part)?;
        }
        // Digits past the ninth are less than a nanosecond.
        let digits = fraction.bytes().chain(iter::repeat(b'0')).take(9);
        is_number(fraction).then(|| {
            let nanoseconds = digits.fold(0, |sum, digit| sum * 10 + u32::from(digit - b'0'));
            Duration::new(seconds, nanoseconds)
        })
    };
    time().ok_or("it has to look like 1:02:03.5, 1:30 or 90")
}
