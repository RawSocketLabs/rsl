//! What the values of samples mean.

use crate::render::curve::Curve;
use crate::render::matrix::Matrix;
use crate::{Format, Layout};

/// What the values of samples mean, in the numbers of ITU-T H.273. Video streams, MP4, Matroska and PNG all use these.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color {
    /// Which red, green, blue and white are meant (`ColourPrimaries`): 1 for HD and most screens, 9 for UHD.
    pub primaries: u8,

    /// How values stand for light (`TransferCharacteristics`): 1 for HD, 13 for sRGB, 16 and 18 for HDR.
    pub transfer: u8,

    /// How brightness and color are made from red, green and blue (`MatrixCoefficients`): 1 for HD, 5 or 6 for SD, 9 for
    /// UHD. With 0 they are not mixed: the planes of [`Layout::Yuv444`] are then green, blue and red, or Y, Z and X.
    /// [`Layout::Rgb`] keeps its own order.
    ///
    /// [`Layout::Yuv444`]: crate::Layout::Yuv444
    /// [`Layout::Rgb`]: crate::Layout::Rgb
    pub matrix: u8,

    /// Which values stand for black and white.
    pub range: Range,
}

/// Which values stand for black and white.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Range {
    /// Nothing says it.
    #[default]
    Unspecified,

    /// Not the lowest and highest ones, as in nearly all video: 16 and 235 with 8 bits.
    Limited,

    /// The lowest and highest ones, as in nearly all image files.
    Full,
}

impl Color {
    /// The number for "not known" in each of the first three fields.
    pub const UNSPECIFIED: u8 = 2;

    /// Nothing is known.
    pub const UNKNOWN: Self = Self {
        primaries: Self::UNSPECIFIED,
        transfer: Self::UNSPECIFIED,
        matrix: Self::UNSPECIFIED,
        range: Range::Unspecified,
    };

    /// What screens expect, and what most images of red, green and blue are. It is not for planes of brightness and
    /// color, as those have another matrix.
    pub const SRGB: Self = Self {
        primaries: 1,
        transfer: 13,
        matrix: 0,
        range: Range::Full,
    };

    /// With what `other` says about anything that is not known here. What a container says about colors comes before
    /// what the stream in it says.
    #[must_use]
    pub const fn or(self, other: Self) -> Self {
        Self {
            primaries: Self::first(self.primaries, other.primaries),
            transfer: Self::first(self.transfer, other.transfer),
            matrix: Self::first(self.matrix, other.matrix),
            range: match self.range {
                Range::Unspecified => other.range,
                known => known,
            },
        }
    }

    /// Only what [`Picture::rendered`](crate::Picture::rendered) can make use of. Any other number is not known in the new
    /// one, such as those that are reserved.
    ///
    /// ```
    /// use media_picture::Color;
    ///
    /// let stated = Color { primaries: 12, transfer: 3, ..Color::SRGB };
    /// let known = stated.renderable();
    /// assert_eq!((known.primaries, known.transfer), (12, Color::UNSPECIFIED));
    /// // So something else can take its place.
    /// assert_eq!(known.or(Color::SRGB).transfer, 13);
    /// ```
    #[must_use]
    pub fn renderable(self) -> Self {
        let known = |number, is_known| {
            if is_known { number } else { Self::UNSPECIFIED }
        };
        Self {
            primaries: known(self.primaries, Matrix::between(self.primaries, 1).is_some()),
            transfer: known(self.transfer, Curve::new(self.transfer).is_some()),
            matrix: known(self.matrix, Matrix::of_coefficients(self.matrix).is_some()),
            range: self.range,
        }
    }

    /// With the usual for anything that is not known in a picture of this format.
    ///
    /// [`Layout::Rgb`] is taken for sRGB. Video says nothing in many files, and then its size and what else is known
    /// have to do:
    ///
    /// - The primaries and the matrix of UHD (both 9) come together, so one stands for the other. Both are also taken if
    ///   neither is known, but the transfer is one of UHD or HDR (14, 15, 16 or 18).
    /// - Else, the matrix is that of HD (1) with 1280 samples in a row or more, or more than 576 rows, and that of SD (6)
    ///   if it is smaller.
    /// - The primaries are those of HD (1), but for SD with 480 or 486 rows (6) or 576 (5), unless its matrix is known
    ///   to be another.
    /// - The transfer is that of HD (1), and the range limited, even for planes of green, blue and red.
    #[must_use]
    pub fn completed(self, format: &Format) -> Self {
        if format.layout == Layout::Rgb {
            return self.or(Self::SRGB);
        }
        let is_large = format.width >= 1280 || format.height > 576;
        let is_open = (self.primaries, self.matrix) == (Self::UNSPECIFIED, Self::UNSPECIFIED);
        let is_wide = is_open && matches!(self.transfer, 14 | 15 | 16 | 18);
        let primaries = match (self.matrix, format.height) {
            _ if is_wide => 9,
            (9, _) => 9,
            (Self::UNSPECIFIED | 5 | 6, 480 | 486) if !is_large => 6,
            (Self::UNSPECIFIED | 5 | 6, 576) if !is_large => 5,
            _ => 1,
        };
        self.or(Self {
            primaries,
            transfer: 1,
            matrix: match self.primaries {
                9 => 9,
                _ if is_wide => 9,
                _ if is_large => 1,
                _ => 6,
            },
            range: Range::Limited,
        })
    }

    /// The first of two numbers if it is known, and else the second.
    const fn first(first: u8, second: u8) -> u8 {
        if first == Self::UNSPECIFIED {
            second
        } else {
            first
        }
    }
}

impl Default for Color {
    fn default() -> Self {
        Self::UNKNOWN
    }
}
