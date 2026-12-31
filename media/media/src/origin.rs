//! Where the bytes of a source are, and how to read them more than once.

use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use crate::{Action, Error, ErrorKind};

/// Where the bytes of a [`Source`](crate::Source) are.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Origin {
    /// A file that was opened by its name.
    File {
        path: PathBuf,

        /// What it was like then.
        stamp: Stamp,
    },

    /// A copy of what came through a pipe.
    Spool(Spool),

    /// Nowhere yet: it is only planned. It may have no name.
    Planned(Option<PathBuf>),
}

/// What tells whether a file is still the same one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    len: u64,

    /// `None` on systems that do not know.
    modified: Option<SystemTime>,

    /// File system and file number distinguish two names swapped by rename.
    #[cfg(unix)]
    identity: (u64, u64),

    /// Also catches an in-place edit followed by restoration of the old mtime.
    #[cfg(unix)]
    changed: (i64, i64),

    /// Best available additional timestamp without a portable file number.
    #[cfg(not(unix))]
    created: Option<SystemTime>,
}

/// A file without a name, which is gone once nothing uses it any more. All that read it share the place where the
/// system reads next, so each keeps its own and has the file to itself while it reads.
#[derive(Clone, Debug)]
pub(crate) struct Spool(Arc<Mutex<File>>);

/// The bytes of an [`Origin`], from some place on.
#[derive(Debug)]
pub(crate) enum Reading {
    File(File),

    Spool {
        spool: Spool,

        /// Where it reads next.
        at: u64,
    },
}

impl Stamp {
    fn of(metadata: &fs::Metadata) -> Self {
        Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(unix)]
            identity: (metadata.dev(), metadata.ino()),
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            #[cfg(not(unix))]
            created: metadata.created().ok(),
        }
    }
}

impl Origin {
    /// What people are told of something that came through a pipe, and of a new file that has no name.
    pub(crate) const PIPED: &'static str = "piped input";
    const UNNAMED: &'static str = "new file";

    /// Opens a file for the first time, and says how long it is.
    pub(crate) fn of_path(path: &Path) -> Result<(Self, Reading, u64), ErrorKind> {
        // Asked first, because opening a pipe waits until something writes to it.
        if !fs::metadata(path)?.is_file() {
            return Err(ErrorKind::NotAFile);
        }
        let file = File::open(path)?;
        let stamp = Stamp::of(&file.metadata()?);
        let path = path.into();
        Ok((Self::File { path, stamp }, Reading::File(file), stamp.len))
    }

    /// Check an input path before creating output or reopening it.
    pub(crate) fn check_path(&self) -> Result<(), ErrorKind> {
        if let Self::File { path, stamp } = self
            && Stamp::of(&fs::metadata(path)?) != *stamp
        {
            return Err(ErrorKind::Changed);
        }
        Ok(())
    }

    /// Opens it again, if it is still the one that was read.
    pub(crate) fn open(&self) -> Result<Reading, ErrorKind> {
        match self {
            Self::File { path, stamp } => {
                // A replacement could be a pipe whose open would block.
                self.check_path()?;
                let file = File::open(path)?;
                if Stamp::of(&file.metadata()?) != *stamp {
                    return Err(ErrorKind::Changed);
                }
                Ok(Reading::File(file))
            }
            Self::Spool(spool) => Ok(spool.read()),
            Self::Planned(_) => Err(io::Error::from(io::ErrorKind::NotFound).into()),
        }
    }

    /// Whether what was opened again is still what was read.
    pub(crate) fn check(&self, reading: &Reading) -> Result<(), ErrorKind> {
        if let (Self::File { path, stamp }, Reading::File(file)) = (self, reading) {
            // A rename while reading need not change the open file.
            if Stamp::of(&file.metadata()?) != *stamp || Stamp::of(&fs::metadata(path)?) != *stamp {
                return Err(ErrorKind::Changed);
            }
        }
        Ok(())
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        match self {
            Self::File { path, .. } => Some(path),
            Self::Spool(_) => None,
            Self::Planned(path) => path.as_deref(),
        }
    }

    /// Its path, or what to call it without one.
    pub(crate) fn name(&self) -> &Path {
        let other = match self {
            Self::Spool(_) => Self::PIPED,
            Self::File { .. } | Self::Planned(_) => Self::UNNAMED,
        };
        self.path().unwrap_or(Path::new(other))
    }
}

impl Spool {
    /// Bytes to copy at once.
    const BUFFER: usize = 1 << 18;

    /// Avoid memory-backed /tmp by default on Unix, including for a complete
    /// video encoded during planning.
    pub(crate) fn folder() -> PathBuf {
        let asked = env::var_os("TMPDIR").filter(|folder| !folder.is_empty());
        let usual = Path::new("/var/tmp");
        if cfg!(unix) && asked.is_none() && usual.is_dir() {
            usual.into()
        } else {
            env::temp_dir()
        }
    }

    /// Copies all that `reader` gives into a file in `folder`, and says how much that is.
    pub(crate) fn fill(mut reader: impl Read, folder: &Path) -> Result<(Self, u64), Error> {
        let storing = |error| Error::new(Action::Store, folder, error);
        let reading = |error| Error::new(Action::Open, Path::new(Origin::PIPED), error);
        // This says best why a folder can't be used.
        folder.metadata().map_err(storing)?;
        // Its error also names the folder, which is said already.
        let file = tempfile::tempfile_in(folder);
        let mut file = file.map_err(|error| storing(plain(&error)))?;
        let mut buffer = vec![0; Self::BUFFER];
        let mut len = 0;
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    file.write_all(&buffer[..count]).map_err(storing)?;
                    len += count as u64;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(reading(error)),
            }
        }
        Ok((Self::from_file(file), len))
    }

    /// Adopt a completed temporary file. Each reader starts at byte zero.
    pub(crate) fn from_file(file: File) -> Self {
        Self(Arc::new(Mutex::new(file)))
    }

    pub(crate) fn read(&self) -> Reading {
        Reading::Spool {
            spool: self.clone(),
            at: 0,
        }
    }

    /// The file. Whoever has it seeks first, so it does not matter where it was left.
    fn lock(&self) -> MutexGuard<'_, File> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl PartialEq for Spool {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Reading {
    /// The same bytes, to be read from another place. Of the two, only one may be read from then on until it is
    /// told where.
    pub(crate) fn again(&self) -> io::Result<Self> {
        Ok(match self {
            Self::File(file) => Self::File(file.try_clone()?),
            Self::Spool { spool, .. } => spool.read(),
        })
    }
}

impl Read for Reading {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::File(file) => file.read(buffer),
            Self::Spool { spool, at } => {
                let mut file = spool.lock();
                file.seek(SeekFrom::Start(*at))?;
                let count = file.read(buffer)?;
                *at += count as u64;
                Ok(count)
            }
        }
    }
}

impl Seek for Reading {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        match self {
            Self::File(file) => file.seek(to),
            Self::Spool { spool, at } => {
                let mut file = spool.lock();
                file.seek(SeekFrom::Start(*at))?;
                *at = file.seek(to)?;
                Ok(*at)
            }
        }
    }
}

/// The error without the path that `tempfile` puts in front of it.
fn plain(error: &io::Error) -> io::Error {
    error.kind().into()
}
