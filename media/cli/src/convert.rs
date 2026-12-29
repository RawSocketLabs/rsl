//! `rmedia convert`: new files whose sound is decoded, and stored in another way.

use std::error::Error;
use std::io::Write;

use clap::Args;
use media::{Caveat, Container, ErrorKind};

use crate::cut::Time;
use crate::files::{As, Files};

/// Decode sound, and store it in another way
///
/// So far this makes WAV and FLAC files, of other such files, and of a track of MP4, QuickTime, Matroska, WebM and
/// Ogg files. The sound has to be FLAC, Opus, or PCM with whole numbers. Of FLAC and PCM, the new file has the very same
/// samples: nothing is rounded, mixed or moved. Of Opus, it has what a decoder makes of it, in 16 bits at 48000 Hz.
///
/// Where some samples are damaged or missing there is silence instead, so all others stay where they were. If the last
/// are missing, it ends earlier. What is printed says so, and rmedia exits with 1, so that you don't delete the source
/// by mistake.
#[derive(Args)]
#[expect(clippy::doc_markdown, reason = "people read it in a terminal")]
pub(crate) struct Convert {
    #[command(flatten)]
    files: Files,

    #[command(flatten)]
    kind: As,

    /// The track with this number, if there are several with sound. `rmedia inspect` lists them
    #[arg(long, value_name = "NUMBER")]
    track: Option<u32>,

    #[command(flatten)]
    time: Time,
}

impl Convert {
    pub(crate) fn run(&self, out: &mut impl Write) -> Result<(), Box<dyn Error>> {
        let range = self.time.range()?;
        let container = self.kind.container(&self.files)?;
        let container = container.ok_or_else(|| {
            Files::wrong("a new file that goes into a pipe has no name to say what it is to be: add --as wav or --as flac")
        })?;
        if !matches!(container, Container::Wav | Container::Flac) {
            return Err(Files::wrong(
                "rmedia convert only makes WAV and FLAC files yet",
            ));
        }
        let source = self.files.open_tracks()?;
        let part = source.range(range);
        let part = match self.track {
            Some(track) => part.keep([track]),
            None => part,
        };
        let new = part.convert_as(container).map_err(Self::explain)?;
        let problem = Self::problem(new.caveats());
        self.files.finish(new, problem, out)
    }

    /// Says what to do about it, if that is an option of this command.
    fn explain(error: media::Error) -> Box<dyn Error> {
        match error.kind {
            ErrorKind::SeveralTracks(_) => {
                format!("{error}: {}. Choose one with --track", error.kind).into()
            }
            ErrorKind::NoSound => {
                format!("{error}: {}. rmedia inspect lists the tracks", error.kind).into()
            }
            _ => error.into(),
        }
    }

    /// Why the new file can't replace the source, if so.
    fn problem(caveats: &[Caveat]) -> Option<&'static str> {
        let is_missing = |caveat: &Caveat| {
            matches!(
                caveat,
                Caveat::Damaged
                    | Caveat::StartsLate { .. }
                    | Caveat::Silence { .. }
                    | Caveat::CutShort { .. }
            )
        };
        let is_twice = |caveat: &Caveat| matches!(caveat, Caveat::Overlaps { .. });
        let is_another = |caveat: &Caveat| matches!(caveat, Caveat::AnotherFile { .. });
        if caveats.iter().any(is_missing) {
            Some("the source is damaged or incomplete: the new file has the rest")
        } else if caveats.iter().any(is_twice) {
            Some(
                "the source has sound that plays at the same time: the new file has only the first of it",
            )
        } else if caveats.iter().any(is_another) {
            Some("the source has another file after its end: the new file has only the first")
        } else if caveats.contains(&Caveat::OtherSound) {
            Some(
                "the source has a checksum of other sound than it holds: the new file has what it holds",
            )
        } else {
            None
        }
    }
}
