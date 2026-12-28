//! What a new picture can be.

use std::ffi::OsStr;
use std::fmt;
use std::path::Path;

use media_picture::Picture;
use media_png::Encoder;

use crate::new_file::NewFile;
use crate::{Action, Error, ErrorKind, Refusal};

/// What the file of a new picture is to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Image {
    /// PNG, which has all pixels as they are.
    Png,
}

impl Image {
    /// What a file of this name should be, by what it ends in.
    #[must_use]
    pub fn of_name(path: impl AsRef<Path>) -> Option<Self> {
        let ending = path.as_ref().extension().and_then(OsStr::to_str)?;
        ending.eq_ignore_ascii_case("png").then_some(Self::Png)
    }

    /// The same for a file that is to be made, if there is none of that name yet.
    ///
    /// [`Shot::plan`](crate::Shot::plan) asks this first. To know it before a source is opened is good where that takes
    /// long, as with [`spool`](crate::spool).
    ///
    /// # Errors
    /// If there is a file already, or the name does not say what it is to be.
    pub fn of_new(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref();
        let image = Self::of_name(path).ok_or(ErrorKind::UnknownImageName);
        let image = image.and_then(|image| NewFile::check_free(path).map(|()| image));
        image.map_err(|kind| Error::new(Action::Write, path, kind))
    }

    /// All of the file for `picture`.
    pub(super) fn encode(self, picture: &Picture) -> Result<Vec<u8>, Refusal> {
        Ok(match self {
            Self::Png => Encoder::new().encode(picture)?,
        })
    }
}

impl fmt::Display for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Png => "PNG",
        })
    }
}
