//! What a file says of its image.

use alloc::vec::Vec;

use media_picture::Format;

use super::Error;
use super::header::{Colors, Header};
use super::segments::Segment;

/// What a file says of its image, without decoding it.
///
/// ```
/// use media_jpeg::{Encoder, Info};
/// use media_picture::{Color, Edges, Format, Frame, Layout};
///
/// let mut format = Format::new(256, 100, Layout::Rgb, 8);
/// format.color = Color::SRGB;
/// let frame = Frame::<u8>::new(format, Edges::default(), 1 << 20)?;
/// let file = Encoder::new(90)?.encode(&frame.into())?;
///
/// let info = Info::read(&file)?;
/// assert_eq!((info.format.width, info.format.height), (256, 100));
/// assert!(info.exif.is_none() && info.profile.is_none());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Info {
    /// The format of the picture that [`Decoder::decode`](crate::Decoder::decode) gives. Its colors are those of sRGB,
    /// whatever the [`profile`](Self::profile) says.
    pub format: Format,

    /// Whether the image gets finer from scan to scan.
    pub is_progressive: bool,

    /// What the camera or a program noted (Exif), such as which side is up. It has the structure of a TIFF file, and is
    /// not read here. If there are several, this is the first one.
    pub exif: Option<Vec<u8>>,

    /// The color profile (ICC), of which [`Color::of_profile`](media_picture::Color::of_profile) may know the meaning.
    ///
    /// Large ones come in parts. If one is missing, this ends before it, so it can even be empty.
    pub profile: Option<Vec<u8>>,
}

impl Info {
    /// Reads what comes before the data of the image that a file starts with.
    ///
    /// The image itself is not looked at, so it may still not be possible to decode it.
    ///
    /// # Errors
    ///
    /// If it is no JPEG image, one that this crate can't decode, or one that ends or is damaged before its data starts.
    pub fn read(file: &[u8]) -> Result<Self, Error> {
        let mut rest = Segment::start(file)?;
        let mut colors = Colors::default();
        let mut header = None;
        let mut exif = None;
        let mut parts = Parts {
            data: [None; 256],
            is_any: false,
        };
        while let Some(segment) = Segment::next(&mut rest)? {
            let data = segment.data;
            match segment.kind {
                0xDA => {
                    let header = header.ok_or(Error::Missing("image header"))?;
                    let (format, _) = Header::format(&header, colors)?;
                    return Ok(Self {
                        format,
                        is_progressive: header.is_progressive,
                        exif: exif.map(<[u8]>::to_vec),
                        profile: parts.joined(),
                    });
                }
                0xE1 => {
                    // The last byte before it says nothing.
                    if let [b'E', b'x', b'i', b'f', 0, _, data @ ..] = data {
                        exif.get_or_insert(data);
                    }
                }
                0xE2 => {
                    if let Some(part) = data.strip_prefix(b"ICC_PROFILE\0") {
                        parts.add(part);
                    }
                }
                _ if segment.is_header() => {
                    if header.is_some() {
                        return Err(Error::Value("second image header"));
                    }
                    header = Some(Header::read(segment.kind, data)?);
                }
                kind => colors.read(kind, data),
            }
        }
        Err(header.map_or(Error::NoImage, |_| Error::Damaged))
    }
}

/// The parts of a color profile that were found so far.
struct Parts<'a> {
    /// What each number has, from 1 on. Of two with the same number, this is the first one.
    data: [Option<&'a [u8]>; 256],

    /// Whether there were any, even if nothing can be read of them.
    is_any: bool,
}

impl<'a> Parts<'a> {
    /// Notes the next one, which starts with its number and how many there are (ICC Technical Note 10-2021).
    fn add(&mut self, part: &'a [u8]) {
        self.is_any = true;
        if let [number, _, data @ ..] = part {
            self.data[usize::from(*number)].get_or_insert(data);
        }
    }

    /// The profile up to the first one that is missing.
    fn joined(&self) -> Option<Vec<u8>> {
        let parts = self.data[1..].iter().map_while(|part| *part);
        self.is_any.then(|| parts.flatten().copied().collect())
    }
}
