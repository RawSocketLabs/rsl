//! Color, sampling and sizes (sections 6.2.1 to 6.2.6 and 7.2.1 to 7.2.6).

use media_picture::{Color, Format, Layout, Range, Siting};

use crate::bits::Bits;
use crate::{Error, Reference};

/// Color and sampling as signaled by a VP9 keyframe, before the frame size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ColorConfig {
    /// VP9 profile, from 0 to 3.
    pub profile: u8,

    /// Number of bits per sample, either 8, 10 or 12.
    pub depth: u8,

    /// The VP9 `color_space` number. Zero leaves it to the container, and 7 denotes sRGB.
    pub color_space: u8,

    /// Relative plane sizes. sRGB has three full-size planes in green, blue, red order.
    pub layout: Layout,

    /// Nominal sample range, always full for sRGB.
    pub range: Range,
}

impl ColorConfig {
    /// Reads just enough of the first frame to describe a track's color and sampling.
    /// As in [`Image::keyframe`], a hidden keyframe counts. A redisplay or any other
    /// kind of frame returns `None`. No size, tile data or index is required.
    ///
    /// # Errors
    ///
    /// On an invalid or incomplete prefix. A keyframe needs five bytes, or six
    /// for profile 3 with a color space other than sRGB.
    pub fn keyframe(bytes: &[u8]) -> Result<Option<Self>, Error> {
        let mut bits = Bits::new(bytes);
        let Some(profile) = bits.key_profile()? else {
            return Ok(None);
        };
        Ok(Some(Self::read(&mut bits, profile, true)?))
    }

    fn read(bits: &mut Bits<'_>, profile: u8, key: bool) -> Result<Self, Error> {
        if bits.short()? != 0x4983 || bits.byte(8)? != 0x42 {
            return Err(Error::Value("frame sync code"));
        }

        // Profile zero intra-only frames have no color_config syntax.
        if !key && profile == 0 {
            return Ok(Self {
                profile,
                depth: 8,
                color_space: 1,
                layout: Layout::Yuv420,
                range: Range::Unspecified,
            });
        }
        let depth = if profile < 2 {
            8
        } else if bits.flag()? {
            12
        } else {
            10
        };
        let space = bits.byte(3)?;
        let odd = profile & 1 != 0;
        let (range, layout) = if space == 7 {
            if !odd {
                return Err(Error::Value("color_space"));
            }
            (Range::Full, Layout::Yuv444)
        } else {
            let range = if bits.flag()? {
                Range::Full
            } else {
                Range::Limited
            };
            let layout = if odd {
                match bits.byte(2)? {
                    0 => Layout::Yuv444,
                    1 => Layout::Yuv440,
                    2 => Layout::Yuv422,
                    _ => return Err(Error::Value("subsampling")),
                }
            } else {
                Layout::Yuv420
            };
            (range, layout)
        };
        if odd {
            bits.zero()?;
        }
        Ok(Self {
            profile,
            depth,
            color_space: space,
            layout,
            range,
        })
    }
}

/// The description that stays with a picture, including when it is shown again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Image {
    /// VP9 profile, from 0 to 3.
    pub profile: u8,

    /// The VP9 `color_space` number. Zero leaves it to the container, and 7 denotes sRGB.
    pub color_space: u8,

    /// Dimensions, storage and color of the decoded samples. For sRGB the planes are
    /// green, blue and red, in that order.
    pub format: Format,

    /// Preferred width on display. Decoding does not scale the picture.
    pub render_width: u32,

    /// Preferred height on display.
    pub render_height: u32,
}

impl Image {
    /// Bytes sufficient to read through the optional render size of any keyframe.
    /// At most 9 bits precede the sync code, followed by 24 bits of sync, up to 8
    /// of color configuration, 32 of coded size and up to 33 of render size.
    pub const KEYFRAME_PREFIX: usize = 14;

    /// Reads a keyframe's picture description from the beginning of a frame.
    /// A hidden keyframe counts. Returns `None` for a redisplay or a frame that
    /// is not a keyframe, including an intra-only frame.
    ///
    /// Only the first frame of a packet is examined. For example, a copy cut
    /// may need to know whether a packet starts with a keyframe, even when a
    /// container marks every packet as independent. This does not validate the
    /// rest of the header, compressed data or a superframe index.
    ///
    /// # Errors
    ///
    /// On an invalid or incomplete prefix. At most [`Self::KEYFRAME_PREFIX`]
    /// bytes are needed, even when a separate render size is given.
    pub fn keyframe(bytes: &[u8]) -> Result<Option<Self>, Error> {
        let mut bits = Bits::new(bytes);
        let Some(profile) = bits.key_profile()? else {
            return Ok(None);
        };
        let (image, _) = Self::intra(&mut bits, profile, true)?;
        Ok(Some(image))
    }

    /// Keyframes and intra-only frames carry their own sizes and refresh masks.
    pub(crate) fn intra(bits: &mut Bits<'_>, profile: u8, key: bool) -> Result<(Self, u8), Error> {
        let ColorConfig {
            depth,
            color_space: space,
            range,
            layout,
            ..
        } = ColorConfig::read(bits, profile, key)?;
        let refreshes = if key { 255 } else { bits.byte(8)? };
        let (width, height) = size(bits)?;
        let mut format = Format::new(width, height, layout, depth);
        format.color = color(space, range, depth);
        if matches!(layout, Layout::Yuv420 | Layout::Yuv422) {
            format.siting = Siting::TopLeft;
        }
        let image = Self::with_render(bits, profile, space, format)?;
        Ok((image, refreshes))
    }

    /// An inter frame can take its size from any one of its three references.
    pub(crate) fn inter(
        bits: &mut Bits<'_>,
        profile: u8,
        previous: Self,
        references: &[Reference; 3],
    ) -> Result<Self, Error> {
        let mut format = previous.format;
        let mut inherited = None;
        for reference in references {
            let other = reference.image;
            if other.profile != profile
                || other.color_space != previous.color_space
                || other.format.layout != format.layout
                || other.format.luma_bits != format.luma_bits
            {
                return Err(Error::Value("reference format"));
            }
            if inherited.is_none() && bits.flag()? {
                inherited = Some((other.format.width, other.format.height));
            }
        }
        (format.width, format.height) = match inherited {
            Some(size) => size,
            None => size(bits)?,
        };
        let image = Self::with_render(bits, profile, previous.color_space, format)?;
        if !references
            .iter()
            .any(|reference| image.can_use(reference.image))
        {
            return Err(Error::Value("reference size"));
        }
        Ok(image)
    }

    /// At least one selected reference must fit. Each one actually used for prediction must too.
    pub(crate) fn can_use(self, other: Self) -> bool {
        let fits = |current: u32, source: u32| source <= 2 * current && current <= 16 * source;
        fits(self.format.width, other.format.width) && fits(self.format.height, other.format.height)
    }

    fn with_render(
        bits: &mut Bits<'_>,
        profile: u8,
        color_space: u8,
        format: Format,
    ) -> Result<Self, Error> {
        let (render_width, render_height) = if bits.flag()? {
            size(bits)?
        } else {
            (format.width, format.height)
        };
        Ok(Self {
            profile,
            color_space,
            format,
            render_width,
            render_height,
        })
    }
}

/// Both dimensions are coded minus one. A side can be 65536 samples long.
fn size(bits: &mut Bits<'_>) -> Result<(u32, u32), Error> {
    Ok((bits.short()? + 1, bits.short()? + 1))
}

/// Corresponding H.273 numbers. BT.601 alone does not identify the primaries.
/// Use the non-constant luminance default for BT.2020 unless the container says otherwise.
fn color(space: u8, range: Range, depth: u8) -> Color {
    let unknown = Color::UNSPECIFIED;
    let (primaries, transfer, matrix) = match space {
        1 => (unknown, unknown, 6),
        2 => (1, 1, 1),
        3 => (6, 6, 6),
        4 => (7, 7, 7),
        5 => (9, if depth == 12 { 15 } else { 14 }, 9),
        7 => return Color::SRGB,
        _ => (unknown, unknown, unknown),
    };
    Color {
        primaries,
        transfer,
        matrix,
        range,
    }
}
