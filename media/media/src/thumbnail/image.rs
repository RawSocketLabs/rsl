//! What a new picture can be.

use std::ffi::OsStr;
use std::fmt;
use std::path::Path;

use super::shot::Ready;
use crate::new_file::NewFile;
use crate::{Action, Error, ErrorKind, Refusal};

/// What the file of a new picture is to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Image {
    /// PNG, which has all pixels as they are.
    Png,

    /// JPEG, which is many times smaller for pictures of a camera, but not exactly the same. Its colors have half the
    /// width and height, as those of most videos do.
    Jpeg,
}

impl Image {
    /// That of a JPEG file if none is asked for.
    const QUALITY: u8 = 90;

    /// What a file of this name should be, by what it ends in.
    #[must_use]
    pub fn of_name(path: impl AsRef<Path>) -> Option<Self> {
        let ending = path.as_ref().extension().and_then(OsStr::to_str)?;
        match ending.to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            _ => None,
        }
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

    /// What makes such files, for a quality from 1 to 100 or the usual one.
    pub(super) fn encoder(self, quality: Option<u8>) -> Result<Encoder, ErrorKind> {
        match self {
            Self::Png if quality.is_some() => Err(ErrorKind::NoQuality(self)),
            Self::Png => Ok(Encoder::Png(media_png::Encoder::new())),
            Self::Jpeg => {
                let quality = quality.unwrap_or(Self::QUALITY);
                let encoder = media_jpeg::Encoder::new(quality);
                let encoder = encoder.map_err(|_| ErrorKind::Quality(quality))?;
                Ok(Encoder::Jpeg(encoder))
            }
        }
    }
}

/// Makes files of one kind of picture.
#[derive(Clone, Copy, Debug)]
pub(super) enum Encoder {
    /// See [`Image::Png`].
    Png(media_png::Encoder),

    /// See [`Image::Jpeg`].
    Jpeg(media_jpeg::Encoder),
}

impl Encoder {
    /// All of the file for what is to be made of a picture.
    pub(super) fn encode(self, ready: &Ready) -> Result<Vec<u8>, Refusal> {
        let (picture, color, to) = (&ready.picture, ready.color, &ready.rendering);
        Ok(match (self, &ready.alpha) {
            (Self::Png(encoder), Some(alpha)) => {
                let (picture, alpha) = picture.rendered_with_alpha(alpha, color, to)?;
                encoder.encode_with_alpha(&picture, &alpha)?
            }
            (Self::Png(encoder), None) => encoder.encode(&picture.rendered(color, to)?)?,
            (Self::Jpeg(encoder), Some(alpha)) => {
                encoder.encode(&picture.rendered_on_white(alpha, color, to)?)?
            }
            (Self::Jpeg(encoder), None) => encoder.encode(&picture.rendered(color, to)?)?,
        })
    }
}

impl fmt::Display for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
        })
    }
}
