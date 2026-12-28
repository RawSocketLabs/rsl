//! Where a command reads from, and what it makes of that. Either can be a pipe.

use std::error::Error;
use std::fs::{self, File, Metadata};
use std::io::{self, IsTerminal, Write};
#[cfg(windows)]
use std::os::windows::io::AsHandle;
#[cfg(unix)]
use std::os::{fd::AsFd, unix::fs::MetadataExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::builder::{PathBufValueParser, TypedValueParser};
use clap::error::ErrorKind;
use clap::{Args, ValueEnum};
use media::{Caveat, Container, Selection, Source};

use crate::cut::parse_time;

/// What every command that makes a file is given.
#[derive(Args)]
pub(crate) struct Files {
    /// An MP4, QuickTime, Matroska or WebM file, or - for one that comes through a pipe
    #[expect(clippy::doc_markdown, reason = "people read it in a terminal")]
    #[arg(value_parser = Place::parser())]
    file: Place,

    /// The file to make, which must not exist yet. Its name says what kind it is to be. With - it goes
    /// into a pipe
    #[arg(value_parser = Place::parser())]
    new: Place,

    /// What kind of file goes into a pipe. Without this it is the same as that of the source
    #[arg(long = "as", value_name = "KIND")]
    kind: Option<Kind>,

    /// Make an MP4 file of fragments, each at least this long, for players in web pages
    #[arg(long, value_name = "TIME", value_parser = parse_time)]
    fragments: Option<Duration>,

    /// Only say what the new file would be
    #[arg(long, display_order = 1000)]
    plan: bool,
}

/// A file, as the command line names it.
#[derive(Clone)]
pub(crate) enum Place {
    /// Standard input or output, for which `-` stands.
    Pipe,

    Path(PathBuf),
}

/// What a file without a name can be made.
#[derive(Clone, Copy, ValueEnum)]
enum Kind {
    Mp4,
    Mov,
    Mkv,
    Webm,
}

/// An open source, and what is to be made of it.
pub(crate) struct Job<'a> {
    files: &'a Files,
    pub(crate) source: Source,
    container: Container,
}

impl Place {
    pub(crate) fn parser() -> impl TypedValueParser<Value = Self> {
        PathBufValueParser::new().map(|path| {
            if path == Path::new("-") {
                Self::Pipe
            } else {
                Self::Path(path)
            }
        })
    }

    /// Opens what is there. What comes through a pipe is stored first, in `folder` if there is a better one than
    /// the usual.
    pub(crate) fn open(&self, folder: Option<&Path>) -> Result<Source, Box<dyn Error>> {
        let input = io::stdin();
        Ok(match (self, folder) {
            (Self::Path(path), _) => media::open(path)?,
            (Self::Pipe, _) if input.is_terminal() => {
                return Err("nothing is piped in, which is what - is for".into());
            }
            (Self::Pipe, Some(folder)) => media::spool_in(input.lock(), folder)?,
            (Self::Pipe, None) => media::spool(input.lock())?,
        })
    }

    /// What the system knows of the file to read. Standard input can be one too.
    fn metadata(&self) -> io::Result<Metadata> {
        let input = io::stdin();
        match self {
            Self::Path(path) => fs::metadata(path),
            #[cfg(unix)]
            Self::Pipe => File::from(input.as_fd().try_clone_to_owned()?).metadata(),
            #[cfg(windows)]
            Self::Pipe => File::from(input.as_handle().try_clone_to_owned()?).metadata(),
        }
    }

    /// The folder that it is in.
    fn folder(&self) -> Option<&Path> {
        let Self::Path(path) = self else {
            return None;
        };
        let folder = path.parent()?;
        let is_here = folder.as_os_str().is_empty();
        Some(if is_here { Path::new(".") } else { folder })
    }
}

impl From<Kind> for Container {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Mp4 => Self::Mp4 { fragments: None },
            Kind::Mov => Self::QuickTime,
            Kind::Mkv => Self::Matroska,
            Kind::Webm => Self::WebM,
        }
    }
}

impl Files {
    /// Opens the source. Whatever can be wrong with the rest is found first, so that nobody waits in vain for
    /// all that comes through a pipe.
    pub(crate) fn open(&self) -> Result<Job<'_>, Box<dyn Error>> {
        let known = match &self.new {
            Place::Path(_) if self.kind.is_some() => {
                return Err(Self::wrong(
                    "--as is only for a new file that goes into a pipe. Any other has a name that says it",
                ));
            }
            Place::Path(path) => Some(Container::of_new(path)?),
            Place::Pipe if !self.plan && io::stdout().is_terminal() => {
                return Err(
                    "the new file would be shown in the terminal: pipe it on, or give it a name"
                        .into(),
                );
            }
            Place::Pipe if !self.plan && self.is_into_source() => {
                return Err("the new file would be written into the one that it is made of".into());
            }
            Place::Pipe => self.kind.map(Container::from),
        };
        let known = known.map(|container| self.in_fragments(container));
        let known = known.transpose()?;
        let source = self.file.open(self.new.folder())?;
        let container = match known {
            Some(container) => container,
            None => self.in_fragments(Container::of_source(&source)?)?,
        };
        Ok(Job {
            files: self,
            source,
            container,
        })
    }

    /// The same container, with fragments if they were asked for.
    fn in_fragments(&self, container: Container) -> Result<Container, Box<dyn Error>> {
        match (self.fragments, container) {
            (None, _) => Ok(container),
            (fragments, Container::Mp4 { .. }) => Ok(Container::Mp4 { fragments }),
            _ => Err(Self::wrong("only an MP4 file can have --fragments")),
        }
    }

    /// Standard output, for bytes that have to arrive: that of the standard library says that all is well if it
    /// can't be written to.
    fn out() -> io::Result<File> {
        let out = io::stdout();
        #[cfg(unix)]
        let out = out.as_fd().try_clone_to_owned()?;
        #[cfg(windows)]
        let out = out.as_handle().try_clone_to_owned()?;
        Ok(out.into())
    }

    /// Whether standard output is the source, as after `>>`, so that the new file would damage it. What can't be
    /// found out is no reason to refuse, and only Unix can tell.
    fn is_into_source(&self) -> bool {
        let out = Self::out().and_then(|out| out.metadata());
        let (Ok(out), Ok(source)) = (out, self.file.metadata()) else {
            return false;
        };
        #[cfg(unix)]
        let is_same = (out.dev(), out.ino()) == (source.dev(), source.ino());
        #[cfg(not(unix))]
        let is_same = false;
        is_same && out.is_file() && source.is_file()
    }

    /// The command itself makes no sense, as `clap` would say it.
    pub(crate) fn wrong(why: &str) -> Box<dyn Error> {
        clap::Error::raw(ErrorKind::ArgumentConflict, format!("{why}\n")).into()
    }
}

impl Job<'_> {
    /// Makes the new file of `part`, unless only the plan was asked for, and prints that. If the file itself goes
    /// to `out`, the plan is printed where errors are.
    pub(crate) fn finish(
        &self,
        part: &Selection<'_>,
        out: &mut impl Write,
    ) -> Result<(), Box<dyn Error>> {
        let Files {
            file, new, plan, ..
        } = self.files;
        let is_real = !plan;
        let plan = part.plan_as(self.container)?;
        let is_damaged = plan.caveats().contains(&Caveat::Damaged);
        let printed = match new {
            Place::Path(path) => {
                let plan = plan.named(path)?;
                if is_real {
                    plan.run()?;
                }
                write!(out, "{plan}")
            }
            Place::Pipe if is_real => {
                plan.write(Files::out()?)?;
                // The new file is whole, and there is nowhere left to say that this failed.
                write!(io::stderr(), "{plan}").ok();
                Ok(())
            }
            Place::Pipe => write!(out, "{plan}"),
        };
        // A program that fails ends its pipe as any other does, so nobody else may notice. That matters more than
        // whether the plan could be printed.
        if is_real && is_damaged && matches!(file, Place::Pipe) {
            return Err(
                "what was piped in is damaged or ended too early: the new file has the rest".into(),
            );
        }
        Ok(printed?)
    }
}
