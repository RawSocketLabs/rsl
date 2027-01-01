//! Where a command reads from, and what it makes of that. Either can be a pipe.

use std::error::Error;
use std::fmt::Display;
use std::fs::{self, File, Metadata};
use std::io::{self, IsTerminal, Write};
#[cfg(windows)]
use std::os::windows::io::AsHandle;
#[cfg(unix)]
use std::os::{fd::AsFd, unix::fs::MetadataExt};
use std::path::{Path, PathBuf};

use clap::builder::{PathBufValueParser, TypedValueParser};
use clap::error::ErrorKind;
use clap::{Args, ValueEnum};
use media::{
    Container, Conversion, ElementaryPlan, Image, Plan, Source, SubtitleFormat, SubtitlePlan,
    Thumbnail,
};

use crate::document::{Forecast, Output, Request, Task};
use crate::with_causes;

/// What every command that makes a file is given.
#[derive(Args)]
pub(crate) struct Files {
    /// The file to read, or - for one that comes through a pipe
    #[arg(value_parser = Place::parser())]
    file: Place,

    /// The file to make, which must not exist yet. Its name says what kind it is to be. With - it goes
    /// into a pipe
    #[arg(value_parser = Place::parser())]
    new: Place,

    /// Only say what the new file would be
    #[arg(long, display_order = 1000)]
    plan: bool,

    /// Print a JSON plan with a digest of the input. Both paths must be named
    #[arg(long, requires = "plan", display_order = 1001)]
    json: bool,
}

/// Output choice for commands that make pictures.
#[derive(Args)]
pub(crate) struct AsImage {
    /// What kind of picture goes into a pipe. Without this it is a PNG file
    #[arg(long = "as", value_name = "KIND")]
    kind: Option<ImageKind>,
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
pub(crate) enum FileKind {
    Mp4,
    Mov,
    Mkv,
    Webm,
    Ts,
    Srt,
    Vtt,
    Wav,
    Flac,
    #[value(alias = "ogg")]
    Opus,
}

/// What a picture without a name can be made.
#[derive(Clone, Copy, ValueEnum)]
enum ImageKind {
    Png,

    #[value(alias = "jpg")]
    Jpeg,
}

/// A new file that is worked out, and neither made yet nor named.
pub(crate) trait Unnamed: Display {
    /// The same with a name.
    type Named: Display + Forecast;

    fn named(self, path: &Path) -> Result<Self::Named, media::Error>;

    fn run(named: &Self::Named) -> Result<(), media::Error>;

    fn write(&self, out: File) -> Result<(), media::Error>;
}

impl Unnamed for Plan<Container> {
    type Named = Plan;

    fn named(self, path: &Path) -> Result<Plan, media::Error> {
        self.named(path)
    }

    fn run(named: &Plan) -> Result<(), media::Error> {
        named.run()
    }

    fn write(&self, out: File) -> Result<(), media::Error> {
        self.write(out)
    }
}

impl Unnamed for ElementaryPlan<()> {
    type Named = ElementaryPlan;

    fn named(self, path: &Path) -> Result<ElementaryPlan, media::Error> {
        self.named(path)
    }

    fn run(named: &ElementaryPlan) -> Result<(), media::Error> {
        named.run()
    }

    fn write(&self, out: File) -> Result<(), media::Error> {
        self.write(out)
    }
}

impl Unnamed for SubtitlePlan<()> {
    type Named = SubtitlePlan;

    fn named(self, path: &Path) -> Result<SubtitlePlan, media::Error> {
        self.named(path)
    }

    fn run(named: &SubtitlePlan) -> Result<(), media::Error> {
        named.run()
    }

    fn write(&self, out: File) -> Result<(), media::Error> {
        self.write(out)
    }
}

impl Unnamed for Conversion<Container> {
    type Named = Conversion;

    fn named(self, path: &Path) -> Result<Conversion, media::Error> {
        self.named(path)
    }

    fn run(named: &Conversion) -> Result<(), media::Error> {
        named.run()
    }

    fn write(&self, out: File) -> Result<(), media::Error> {
        self.write(out)
    }
}

impl Unnamed for Thumbnail<Image> {
    type Named = Thumbnail;

    fn named(self, path: &Path) -> Result<Thumbnail, media::Error> {
        self.named(path)
    }

    fn run(named: &Thumbnail) -> Result<(), media::Error> {
        named.run()
    }

    fn write(&self, out: File) -> Result<(), media::Error> {
        self.write(out)
    }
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
        if self.is_into_source() {
            return Err("standard output would be written into the source file".into());
        }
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

    /// Opens a source for a command that needs tracks.
    pub(crate) fn open_tracks(&self, folder: Option<&Path>) -> Result<Source, Box<dyn Error>> {
        let source = self.open(folder)?;
        if source.images().is_empty() {
            Ok(source)
        } else {
            Err("the source is an image: rmedia thumbnail makes PNG and JPEG files of it".into())
        }
    }

    /// Whether standard output is the source, as after `>>`, so that even a text report would damage it. What can't be
    /// found out is no reason to refuse, and only Unix can tell.
    pub(crate) fn is_into_source(&self) -> bool {
        self.same_file(Files::out())
    }

    /// A regular file, or a descriptor we cannot identify, cannot safely
    /// receive diagnostics when the request paths are unknown.
    pub(crate) fn stderr_may_be_file() -> bool {
        #[cfg(unix)]
        {
            io::stderr()
                .as_fd()
                .try_clone_to_owned()
                .and_then(|fd| File::from(fd).metadata())
                .map_or(true, |metadata| metadata.is_file())
        }
        #[cfg(not(unix))]
        false
    }

    /// A refusal must not be appended to a protected file through stderr.
    pub(crate) fn is_stderr(&self) -> bool {
        #[cfg(unix)]
        {
            let stderr = io::stderr();
            self.same_file(stderr.as_fd().try_clone_to_owned().map(File::from))
        }
        #[cfg(not(unix))]
        false
    }

    fn same_file(&self, stream: io::Result<File>) -> bool {
        let out = stream.and_then(|out| out.metadata());
        let (Ok(out), Ok(source)) = (out, self.metadata()) else {
            return false;
        };
        #[cfg(unix)]
        let is_same = (out.dev(), out.ino()) == (source.dev(), source.ino());
        #[cfg(not(unix))]
        let is_same = false;
        is_same && out.is_file() && source.is_file()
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
    pub(crate) fn folder(&self) -> Option<&Path> {
        let Self::Path(path) = self else {
            return None;
        };
        let folder = path.parent()?;
        let is_here = folder.as_os_str().is_empty();
        Some(if is_here { Path::new(".") } else { folder })
    }
}

impl TryFrom<FileKind> for Container {
    type Error = Box<dyn Error>;

    fn try_from(kind: FileKind) -> Result<Self, Self::Error> {
        Ok(match kind {
            FileKind::Mp4 => Self::Mp4 { fragments: None },
            FileKind::Mov => Self::QuickTime,
            FileKind::Mkv => Self::Matroska,
            FileKind::Webm => Self::WebM,
            FileKind::Ts => Self::MpegTs,
            FileKind::Wav => Self::Wav,
            FileKind::Flac => Self::Flac,
            FileKind::Opus => Self::OggOpus { bitrate: None },
            FileKind::Srt | FileKind::Vtt => {
                return Err(Files::wrong(
                    "use rmedia extract for SubRip or WebVTT output",
                ));
            }
        })
    }
}

impl From<ImageKind> for Image {
    fn from(kind: ImageKind) -> Self {
        match kind {
            ImageKind::Png => Self::Png,
            ImageKind::Jpeg => Self::Jpeg,
        }
    }
}

impl AsImage {
    /// What kind of picture to make. As with [`Files::container`], whatever can be wrong with the new file is found here.
    pub(crate) fn image(&self, files: &Files) -> Result<Image, Box<dyn Error>> {
        match files.path()? {
            Some(_) if self.kind.is_some() => Err(Files::named_and_as()),
            Some(path) => Ok(Image::of_new(path)?),
            None => Ok(self.kind.map_or(Image::Png, Image::from)),
        }
    }
}

impl Files {
    pub(crate) fn request(
        &self,
        task: impl FnOnce() -> Task,
    ) -> Result<Option<Request>, Box<dyn Error>> {
        self.json
            .then(|| Request::new(&self.file, &self.new, task()))
            .transpose()
    }

    /// What kind of file to make, if the command says so. Whatever can be wrong with the new file is found here, before
    /// anything is read, so that nobody waits in vain for all that comes through a pipe.
    pub(crate) fn container(
        &self,
        kind: Option<FileKind>,
    ) -> Result<Option<Container>, Box<dyn Error>> {
        match self.path()? {
            Some(_) if kind.is_some() => Err(Self::named_and_as()),
            Some(path) => match Container::of_new(path) {
                Err(error) if Image::of_name(path).is_some() => {
                    let error = with_causes(&error);
                    Err(format!("{error}. rmedia thumbnail makes PNG and JPEG files").into())
                }
                container => Ok(Some(container?)),
            },
            None => kind.map(Container::try_from).transpose(),
        }
    }

    /// Extract uses the destination extension for files, and --as only on pipes.
    pub(crate) fn subtitle_format(
        &self,
        kind: Option<FileKind>,
    ) -> Result<Option<SubtitleFormat>, Box<dyn Error>> {
        match (self.path()?, kind) {
            (Some(_), Some(_)) => Err(Self::named_and_as()),
            (Some(path), None) => Ok(SubtitleFormat::of_name(path)),
            (None, Some(FileKind::Srt)) => Ok(Some(SubtitleFormat::SubRip)),
            (None, Some(FileKind::Vtt)) => Ok(Some(SubtitleFormat::WebVtt)),
            (None, _) => Ok(None),
        }
    }

    /// The name of the new file, unless it goes into a pipe, which has to be able to take it.
    pub(crate) fn path(&self) -> Result<Option<&Path>, Box<dyn Error>> {
        match &self.new {
            Place::Path(path) => Ok(Some(path)),
            Place::Pipe if !self.plan && io::stdout().is_terminal() => Err(
                "the new file would be shown in the terminal: pipe it on, or give it a name".into(),
            ),
            Place::Pipe => Ok(None),
        }
    }

    /// Opens the source.
    pub(crate) fn open(&self) -> Result<Source, Box<dyn Error>> {
        self.file.open(self.new.folder())
    }

    /// The same for a command that needs tracks.
    pub(crate) fn open_tracks(&self) -> Result<Source, Box<dyn Error>> {
        self.file.open_tracks(self.new.folder())
    }

    /// Whether the source comes through a pipe.
    pub(crate) const fn is_piped_in(&self) -> bool {
        matches!(self.file, Place::Pipe)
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

    /// The command itself makes no sense, as `clap` would say it.
    pub(crate) fn wrong(why: &str) -> Box<dyn Error> {
        clap::Error::raw(ErrorKind::ArgumentConflict, format!("{why}\n")).into()
    }

    /// What a new file is to be was said twice.
    fn named_and_as() -> Box<dyn Error> {
        Self::wrong(
            "--as is only for a new file that goes into a pipe. Any other has a name that says it",
        )
    }

    /// Makes the new file, unless only the plan was asked for, and prints that. If the file itself goes to `out`, the
    /// plan is printed where errors are. If the file is made and has a `problem`, that is the error.
    pub(crate) fn finish<New: Unnamed>(
        &self,
        new: New,
        source: &Source,
        problem: Option<&str>,
        out: &mut Output<'_>,
    ) -> Result<(), Box<dyn Error>> {
        let is_real = !self.plan;
        let printed = match &self.new {
            Place::Path(path) => {
                let new = new.named(path)?;
                if out.check(source, &new, problem)? {
                    return Ok(());
                }
                if is_real {
                    New::run(&new)?;
                }
                write!(out.text, "{new}")
            }
            Place::Pipe if is_real => {
                new.write(Self::out()?)?;
                // The new file is whole, and there is nowhere left to say that this failed.
                write!(io::stderr(), "{new}").ok();
                Ok(())
            }
            Place::Pipe => write!(out.text, "{new}"),
        };
        // This matters more than whether the plan could be printed.
        if let Some(problem) = problem.filter(|_| is_real) {
            return Err(problem.into());
        }
        Ok(printed?)
    }
}
