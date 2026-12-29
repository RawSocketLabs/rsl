//! What a file says of its image.

use alloc::vec::Vec;

use compression::{Decompressor, Flush, zlib};
use media_picture::Format;

use super::chunk::Chunk;
use super::{Error, Start};

/// How many bytes of a color profile are decompressed. The largest ones in use have a few million, and a small file
/// could have a thousand times its size.
const LARGEST_PROFILE: usize = 1 << 24;

/// What a file says of its image, without decoding it.
///
/// ```
/// use media_picture::{Color, Edges, Format, Frame, Layout};
/// use media_png::{Encoder, Info};
///
/// let mut format = Format::new(256, 100, Layout::Rgb, 8);
/// format.color = Color::SRGB;
/// let frame = Frame::<u8>::new(format, Edges::default(), 1 << 20)?;
/// let file = Encoder::new().encode(&frame.into())?;
///
/// let info = Info::read(&file)?;
/// assert_eq!((info.format.width, info.format.height), (256, 100));
/// assert!(!info.has_alpha && info.profile.is_none());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Info {
    /// The format of the picture that [`Decoder::decode`](crate::Decoder::decode) gives. Where it says what the colors
    /// mean, that counts more than a [`profile`](Self::profile). So a profile is only for colors that are unknown here.
    pub format: Format,

    /// Whether it says how opaque pixels are. All of them can still be opaque.
    pub has_alpha: bool,

    /// Whether the file has an animation (`acTL`). The image is what programs show that don't know animations, and may
    /// be the first one of it.
    pub is_animated: bool,

    /// What the camera or a program noted (`eXIf`), such as which side is up. It has the structure of a TIFF file, and
    /// is not read here.
    pub exif: Option<Vec<u8>>,

    /// The color profile (`iCCP`), of which [`Color::of_profile`](media_picture::Color::of_profile) may know the
    /// meaning.
    ///
    /// One with a wrong checksum is left out, as when decoding. If only its compressed bytes are wrong, it ends there,
    /// so it can even be empty. No more than 16 MiB are read.
    pub profile: Option<Vec<u8>>,
}

impl Info {
    /// Reads what a file says before the image that it starts with, and after it.
    ///
    /// The image itself is not looked at, so it may still not be possible to decode it.
    ///
    /// # Errors
    ///
    /// If it is no PNG image, one that this crate can't decode, or one that ends or is damaged before its rows start.
    pub fn read(file: &[u8]) -> Result<Self, Error> {
        let Start {
            header,
            mut notes,
            rest,
            ..
        } = Start::read(file)?;
        let (_, has_alpha) = notes.pixels(&header)?;
        let exif = notes.exif.or_else(|| exif(rest));
        Ok(Self {
            format: header.format(notes.color()),
            has_alpha,
            is_animated: notes.is_animated,
            exif: exif.map(<[u8]>::to_vec),
            profile: notes.profile.map(decompressed),
        })
    }
}

/// What a camera noted, if it is after the image: section 11.3.4.5.
fn exif(mut rest: &[u8]) -> Option<&[u8]> {
    while let Ok(Some(chunk)) = Chunk::next(&mut rest) {
        match &chunk.kind {
            b"IEND" => break,
            b"eXIf" => {
                if let Ok(exif) = chunk.needed() {
                    return Some(exif);
                }
            }
            _ => {}
        }
    }
    None
}

/// The profile in the data of its chunk, as far as it can be read: section 11.3.2.3.
fn decompressed(data: &[u8]) -> Vec<u8> {
    let mut profile = Vec::new();
    // After its name come a zero and the only method there is.
    let end = data.iter().position(|&byte| byte == 0);
    if let Some([0, 0, stream @ ..]) = end.map(|end| &data[end..]) {
        let mut decoder = zlib::Decoder::new(LARGEST_PROFILE);
        // What comes before a fault is there.
        let _ = decoder.decompress(stream, &mut profile, Flush::None);
    }
    profile
}
