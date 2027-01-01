//! Making a file that is complete or not there at all.

use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::Path;

use tempfile::{Builder, NamedTempFile};

use crate::{Action, Error, ErrorKind};

/// A new file that has no name yet. Until [`keep`](Self::keep) it is a hidden file next to where it is to be, which
/// is removed if anything fails, but not if the program is killed.
pub(crate) struct NewFile<'a> {
    to: &'a Path,
    file: NamedTempFile,
}

impl<'a> NewFile<'a> {
    /// Starts one that is to be at `to`.
    pub(crate) fn at(to: &'a Path) -> Result<Self, Error> {
        let writing = |error: io::Error| Error::new(Action::Write, to, error);
        Self::check_free(to).map_err(|kind| Error::new(Action::Write, to, kind))?;

        let folder = to.parent().filter(|folder| !folder.as_os_str().is_empty());
        let mut builder = Builder::new();
        Self::let_others_read(&mut builder);
        let folder = folder.unwrap_or(Path::new("."));
        folder.metadata().map_err(writing)?;
        // The error also names the temporary file, which would puzzle people.
        let file = builder.tempfile_in(folder);
        let file = file.map_err(|error| writing(error.kind().into()))?;
        Ok(Self { to, file })
    }

    /// Whether nothing is at `to`, not even a link that leads nowhere.
    pub(crate) fn check_free(to: &Path) -> Result<(), ErrorKind> {
        match to.symlink_metadata() {
            Ok(_) => Err(ErrorKind::Exists),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// Where to write what it is to hold.
    pub(crate) fn file(&self) -> &File {
        self.file.as_file()
    }

    /// Replaces the bytes from `at` on, once everything else is written.
    pub(crate) fn put_at(&self, at: u64, bytes: &[u8]) -> Result<(), Error> {
        let mut file = self.file();
        let put = file.seek(SeekFrom::Start(at));
        let put = put.and_then(|_| file.write_all(bytes));
        put.map_err(|error| Error::new(Action::Write, self.to, error))
    }

    /// Gives it its name, now that it is complete.
    pub(crate) fn keep(self) -> Result<(), Error> {
        let to = self.to;
        match self.file.persist_noclobber(to) {
            Ok(_) => Ok(()),
            Err(failed) if failed.error.kind() == io::ErrorKind::AlreadyExists => {
                Err(Error::new(Action::Write, to, ErrorKind::Exists))
            }
            Err(failed) => Err(Error::new(Action::Write, to, failed.error)),
        }
    }

    /// Temporary files are for their owner alone. This one is to be like any new file.
    #[cfg(unix)]
    fn let_others_read(builder: &mut Builder<'_, '_>) {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt;

        builder.permissions(Permissions::from_mode(0o666));
    }

    #[cfg(not(unix))]
    fn let_others_read(_: &mut Builder<'_, '_>) {}
}
