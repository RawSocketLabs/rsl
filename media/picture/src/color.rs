//! What the values of samples mean.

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
