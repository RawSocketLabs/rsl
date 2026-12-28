//! `rmedia convert`: new files whose sound is decoded, and stored in another way.

use std::error::Error;
use std::io::Write;

use clap::Args;
use media::{Caveat, Container};

use crate::cut::Time;
use crate::files::Files;

/// Decode sound, and store it in another way
///
/// So far this makes WAV files of FLAC files. The new one has the very same samples: nothing is rounded, mixed or
/// moved. Where some are damaged or missing there is silence instead, so all others stay where they were. What is
/// printed says where, and rmedia exits with 1, so that you don't delete the source by mistake.
#[derive(Args)]
pub(crate) struct Convert {
    #[command(flatten)]
    files: Files,

    #[command(flatten)]
    time: Time,
}

impl Convert {
    pub(crate) fn run(&self, out: &mut impl Write) -> Result<(), Box<dyn Error>> {
        let range = self.time.range()?;
        let container = self.files.container()?;
        let container = container.ok_or_else(|| {
            Files::wrong("a new file that goes into a pipe has no name to say what it is to be: add --as wav")
        })?;
        if container != Container::Wav {
            return Err(Files::wrong("rmedia convert only makes WAV files yet"));
        }
        let source = self.files.open()?;
        let new = source.range(range).convert_as(container)?;
        let problem = Self::problem(new.caveats());
        self.files.finish(new, problem, out)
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
        let is_another = |caveat: &Caveat| matches!(caveat, Caveat::AnotherFile { .. });
        if caveats.iter().any(is_missing) {
            Some("the source is damaged or incomplete: the new file has the rest")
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
