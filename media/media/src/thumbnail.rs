//! A picture that is made of one of a video, or of an image.

mod alpha;
mod decoded;
mod image;
mod reel;
mod shot;
mod still;
mod view;

pub(crate) use view::View;

use std::fmt;
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use crate::new_file::NewFile;
use crate::origin::Origin;
use crate::{Action, Caveat, Error};

pub use self::image::Image;
pub use self::shot::Shot;

/// A new file with a picture of a video or an image, which is worked out to the last byte and not written yet.
///
/// `Display` says how large it is and what it shows, and whatever may surprise. `To` is the path it is to have,
/// or only what kind of file it is to be: see [`Shot::plan_as`].
#[derive(Clone)]
#[must_use = "nothing is written until it is run"]
pub struct Thumbnail<To = PathBuf> {
    to: To,
    pub(crate) from: Origin,

    /// The new file, for showing it.
    pub(crate) new: Origin,

    image: Image,
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    shown: Shown,

    /// Whether only a keyframe was asked for.
    pub(crate) is_keyframe: bool,

    caveats: Vec<Caveat>,
}

/// What a [`Thumbnail`] is a picture of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Shown {
    /// One of the pictures of a video.
    Video {
        /// The track it is of, by its index in the source.
        track: u32,

        /// When the picture comes on in the source.
        at: Duration,

        /// The time that was asked for, if the source shows another picture then, or none yet. So it can be if a
        /// [keyframe](Shot::keyframe) was asked for, and also if the first picture comes on later.
        instead_of: Option<Duration>,
    },

    /// The image that the source is.
    Image,
}

impl Shown {
    /// The track it is of, if it is of one.
    pub(crate) const fn track(self) -> Option<u32> {
        match self {
            Self::Video { track, .. } => Some(track),
            Self::Image => None,
        }
    }
}

/// Without the bytes, of which there are many.
impl<To: fmt::Debug> fmt::Debug for Thumbnail<To> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Thumbnail")
            .field("to", &self.to)
            .field("from", &self.from)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("shown", &self.shown)
            .field("caveats", &self.caveats)
            .finish_non_exhaustive()
    }
}

impl<To> Thumbnail<To> {
    /// Says where to put the new file.
    ///
    /// # Errors
    /// If there is a file already.
    pub fn named(self, path: impl Into<PathBuf>) -> Result<Thumbnail, Error> {
        let to = path.into();
        let free = NewFile::check_free(&to);
        free.map_err(|kind| Error::new(Action::Write, &to, kind))?;
        Ok(Thumbnail {
            new: Origin::Planned(Some(to.clone())),
            to,
            from: self.from,
            image: self.image,
            bytes: self.bytes,
            width: self.width,
            height: self.height,
            shown: self.shown,
            is_keyframe: self.is_keyframe,
            caveats: self.caveats,
        })
    }

    /// Writes the file to anything.
    ///
    /// # Errors
    /// If it can't be written.
    pub fn write(&self, mut out: impl Write) -> Result<(), Error> {
        let written = out.write_all(&self.bytes).and_then(|()| out.flush());
        written.map_err(|error| Error::new(Action::Write, self.new.name(), error))
    }

    /// What kind of file it is.
    #[must_use]
    pub const fn image(&self) -> Image {
        self.image
    }

    /// All of the new file.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// How many pixels a row has.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// How many rows there are.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// What it is a picture of.
    #[must_use]
    pub const fn shown(&self) -> Shown {
        self.shown
    }

    /// Whatever may surprise.
    #[must_use]
    pub fn caveats(&self) -> &[Caveat] {
        &self.caveats
    }
}

impl Thumbnail {
    /// Writes the file. It is there as a whole or not at all, and no other is replaced.
    ///
    /// # Errors
    /// If there is a file already, or it can't be written.
    pub fn run(&self) -> Result<(), Error> {
        let new = NewFile::at(&self.to)?;
        let mut file = new.file();
        let written = file.write_all(&self.bytes);
        written.map_err(|error| Error::new(Action::Write, &self.to, error))?;
        new.keep()
    }
}
