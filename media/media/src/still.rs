//! Image files.

use media_picture::{Format, Turn};

use crate::input::Input;
use crate::note::Notes;
use crate::orientation::Orientation;
use crate::{Codec, Coverage, ErrorKind, Fault, Note};

/// An image in a file. It has no time, unlike the pictures of a track.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Still {
    /// How it is coded.
    pub codec: Codec,

    /// Width in pixels as stored. It is shown as the height if it is [turned](Self::turn) by a quarter or three.
    pub width: u32,

    /// Height in the same terms.
    pub height: u32,

    /// Bits of each sample once it is decoded.
    pub bits: u8,

    /// Whether left and right are to be swapped to show it, before it is turned.
    pub is_mirrored: bool,

    /// How far it is to be turned to show it. Cameras store images the way they were held.
    pub turn: Turn,

    /// Whether it says how opaque its pixels are. All of them can still be opaque.
    pub has_alpha: bool,
}

impl Still {
    /// Bytes that an image file may have, as all of it is read at once.
    pub(crate) const LARGEST: u64 = 256 << 20;

    /// What every PNG file starts with.
    const PNG: [u8; 8] = *b"\x89PNG\r\n\x1A\n";

    /// What every JPEG file starts with, up to the kind of its first segment.
    const JPEG: [u8; 3] = [0xFF, 0xD8, 0xFF];

    pub(crate) fn is_jpeg(start: &[u8]) -> bool {
        start.starts_with(&Self::JPEG)
    }

    pub(crate) fn is_png(start: &[u8]) -> bool {
        start.starts_with(&Self::PNG)
    }

    /// Whether a file in the container of MP4 is meant to be read as an image. Those with an animation have tracks, too.
    pub(crate) fn is_heif(start: &[u8]) -> bool {
        let brand = start
            .get(4..12)
            .and_then(|start| start.strip_prefix(b"ftyp"));
        brand.is_some_and(|brand| {
            matches!(
                brand,
                b"heic"
                    | b"heix"
                    | b"heim"
                    | b"heis"
                    | b"hevc"
                    | b"hevx"
                    | b"mif1"
                    | b"msf1"
                    | b"avif"
                    | b"avis"
            )
        })
    }

    pub(crate) fn read_jpeg(
        input: &mut Input<'_>,
    ) -> Result<(media_jpeg::Info, Coverage), ErrorKind> {
        let info = media_jpeg::Info::read(Self::file(input)?).map_err(Fault::Jpeg)?;
        Ok((info, Coverage::Whole))
    }

    pub(crate) fn read_png(
        input: &mut Input<'_>,
        notes: &mut Notes,
    ) -> Result<(media_png::Info, Coverage), ErrorKind> {
        let info = media_png::Info::read(Self::file(input)?).map_err(Fault::Png)?;
        if info.is_animated {
            notes.push(Note::Animation);
        }
        Ok((info, Coverage::Whole))
    }

    /// All of an image file.
    pub(crate) fn file<'a>(input: &'a mut Input<'_>) -> Result<&'a [u8], ErrorKind> {
        let bytes = input.len;
        if bytes > Self::LARGEST {
            return Err(ErrorKind::LargeImage { bytes });
        }
        Ok(input.get(0..bytes)?)
    }

    pub(crate) fn of_jpeg(info: &media_jpeg::Info) -> Self {
        Self::new(Codec::Jpeg, &info.format, info.exif.as_deref(), false)
    }

    pub(crate) fn of_png(info: &media_png::Info) -> Self {
        let exif = info.exif.as_deref();
        Self::new(Codec::Png, &info.format, exif, info.has_alpha)
    }

    fn new(codec: Codec, format: &Format, exif: Option<&[u8]>, has_alpha: bool) -> Self {
        let orientation = exif.and_then(Orientation::of_exif).unwrap_or_default();
        Self {
            codec,
            width: format.width,
            height: format.height,
            bits: format.luma_bits,
            is_mirrored: orientation.is_mirrored,
            turn: orientation.turn,
            has_alpha,
        }
    }

    pub(crate) const fn orientation(&self) -> Orientation {
        Orientation {
            is_mirrored: self.is_mirrored,
            turn: self.turn,
        }
    }
}
