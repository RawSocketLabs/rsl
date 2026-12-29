//! Pictures of image files.

use std::ops::Shr;

use media_picture::{Color, Edges, Frame, Layout, Picture, Sample};

use super::Shown;
use super::decoded::MOST;
use super::shot::{Ready, Shot};
use crate::input::Input;
use crate::{Caveat, ErrorKind, Refusal, Still, Stored};

/// Bytes that a JPEG picture may take. While it is decoded, one that gets finer from scan to scan needs about three times
/// as much.
const MOST_OF_JPEG: u64 = MOST / 3;

/// An image as it is stored, and what is known of its colors.
struct Decoded {
    picture: Picture,

    /// How opaque each pixel is, if any is not wholly so.
    alpha: Option<Picture>,

    /// What the colors are. As far as the file doesn't say it in a way that is known here, they are those of sRGB.
    color: Color,

    is_damaged: bool,

    /// Whether the file says something of them that is not known here, and nothing else in it says the same.
    is_color_unknown: bool,
}

impl Shot<'_> {
    /// Decodes `still`, the first image of the source.
    pub(super) fn of_image(&self, still: &Still) -> Result<Ready, ErrorKind> {
        if let Some(index) = self.track {
            return Err(ErrorKind::NoTrack(index));
        }
        if self.at.is_some() || self.is_keyframe {
            return Err(ErrorKind::NoTimes);
        }
        let origin = self.source.origin();
        let mut input = Input::new(origin.open()?, self.source.size(), 0);
        Still::file(&mut input)?;
        // It is only read once. This way, `file` can be used after the check that it is still the same.
        origin.check(input.reading())?;
        let file = Still::file(&mut input)?;
        let decoded = Decoded::of(self.source.stored(), file);
        let decoded = decoded.map_err(|reason| ErrorKind::no_picture(None, reason))?;

        let format = decoded.picture.format();
        let size = (format.width, format.height);
        let shape = (size.0.into(), size.1.into());
        let orientation = still.orientation();
        let rendering = self
            .most
            .rendering(size, shape, Edges::default(), orientation);
        let caveats = [
            decoded
                .is_damaged
                .then_some(Caveat::DamagedPicture { track: None }),
            decoded.is_color_unknown.then_some(Caveat::UnknownColors),
        ];
        Ok(Ready {
            picture: decoded.picture,
            alpha: decoded.alpha,
            color: decoded.color,
            rendering,
            shown: Shown::Image,
            caveats: caveats.into_iter().flatten().collect(),
        })
    }
}

impl Decoded {
    /// Decodes `file`, of which `stored` is known.
    fn of(stored: &Stored, file: &[u8]) -> Result<Self, Refusal> {
        match stored {
            Stored::Jpeg(info) => {
                // Cameras add others after it, such as a preview. They are not asked for.
                let image = media_jpeg::Decoder::new(MOST_OF_JPEG).decode(file)?;
                let profile = info.profile.as_deref().map(Color::of_profile);
                Ok(Self::new(image.picture, image.is_damaged, [profile, None]))
            }
            Stored::Png(info) => {
                let image = media_png::Decoder::new(MOST).decode(file)?;
                let color = info.format.color;
                let is_stated =
                    (color.primaries, color.transfer) != (Color::UNSPECIFIED, Color::UNSPECIFIED);
                let numbers = is_stated.then_some(color);
                let profile = info.profile.as_deref().map(Color::of_profile);
                // The numbers count more, but only if a decoder knows them: section 11.3.2.6.
                let said = if color.renderable() == color {
                    [numbers, profile]
                } else {
                    [profile, numbers]
                };
                let decoded = Self::new(image.picture, image.is_damaged, said);
                Ok(Self {
                    alpha: image.alpha.filter(Self::is_transparent),
                    ..decoded
                })
            }
            _ => Err(Refusal::NoPictures),
        }
    }

    /// One that is opaque, with all that the file says of the colors, what counts most first.
    fn new(picture: Picture, is_damaged: bool, said: [Option<Color>; 2]) -> Self {
        let format = picture.format();
        let known = said.into_iter().flatten().map(Color::renderable);
        let color = known.fold(Color::UNKNOWN, Color::or);
        // No red, green and blue are in a gray picture.
        let is_colored = format.layout != Layout::Gray;
        let is_open = color.transfer == Color::UNSPECIFIED
            || (is_colored && color.primaries == Color::UNSPECIFIED);
        Self {
            color: color.or(format.color.renderable()).or(Color::SRGB),
            is_damaged,
            is_color_unknown: is_open && said.iter().any(Option::is_some),
            picture,
            alpha: None,
        }
    }

    /// Whether any pixel is not opaque.
    fn is_transparent(alpha: &Picture) -> bool {
        fn of<S: Sample>(alpha: &Frame<S>) -> bool {
            let opaque = u16::MAX.shr(16 - u32::from(alpha.format().luma_bits));
            let mut rows = alpha.plane(0).rows();
            rows.any(|row| row.iter().any(|&sample| sample.into() < opaque))
        }
        match alpha {
            Picture::Eight(alpha) => of(alpha),
            Picture::Sixteen(alpha) => of(alpha),
        }
    }
}
