//! How a picture is laid out.

use crate::Color;

/// How large a picture is, how its planes are laid out and what its samples mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Format {
    /// How many samples of brightness are shown in a row.
    pub width: u32,

    /// How many rows of them are shown.
    pub height: u32,

    /// Which planes there are, and how large they are.
    pub layout: Layout,

    /// How many bits a sample of brightness has, or of any color in [`Layout::Rgb`].
    pub luma_bits: u8,

    /// How many bits a sample of color has. It means nothing without planes for that. Nearly always there are as many
    /// as for brightness, but H.264 and H.265 can have more or fewer.
    pub chroma_bits: u8,

    /// Where the samples of color are, if there are fewer of them.
    pub siting: Siting,

    /// What the values mean.
    pub color: Color,
}

/// Which planes a picture has, and how large they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Layout {
    /// Only brightness.
    Gray,

    /// Brightness, and two of color with half as many samples both ways, as in most video.
    Yuv420,

    /// Brightness, and two of color with half as many samples in a row.
    Yuv422,

    /// Brightness, and two of color with half as many rows, as in some JPEG images that were turned.
    Yuv440,

    /// Brightness, and two of color with a quarter as many samples in a row, as in DV and some JPEG images.
    Yuv411,

    /// Brightness and two of color, all of the same size. If [`Color::matrix`] is 0, they are green, blue and red.
    Yuv444,

    /// Red, green and blue.
    Rgb,
}

/// Where a sample of color is among those of brightness that share it: two by two, or as many as [`Layout::step`] says.
/// It only means something for a direction in which there are fewer of color. So [`Siting::Left`], [`Siting::TopLeft`]
/// and [`Siting::BottomLeft`] are all the same for [`Layout::Yuv422`], which has them in every row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Siting {
    /// Nothing says it.
    #[default]
    Unspecified,

    /// On the first of a row, and in the middle of the rows. Usual in H.264 and most other video.
    Left,

    /// In the middle both ways. Usual in JPEG.
    Center,

    /// On the first of the first row. Usual in HDR video.
    TopLeft,

    /// In the middle of the first row.
    Top,

    /// On the first of the last row.
    BottomLeft,

    /// In the middle of the last row.
    Bottom,
}

impl Format {
    /// Samples of `bits` bits in all planes, whose color is not known.
    #[must_use]
    pub const fn new(width: u32, height: u32, layout: Layout, bits: u8) -> Self {
        Self {
            width,
            height,
            layout,
            luma_bits: bits,
            chroma_bits: bits,
            siting: Siting::Unspecified,
            color: Color::UNKNOWN,
        }
    }

    /// How many bits the samples of a plane have. The first plane is 0.
    #[must_use]
    pub const fn bits(&self, plane: usize) -> u8 {
        match self.layout {
            Layout::Gray | Layout::Rgb => self.luma_bits,
            _ if plane == 0 => self.luma_bits,
            _ => self.chroma_bits,
        }
    }
}

impl Layout {
    /// How many planes there are.
    #[must_use]
    pub const fn planes(self) -> usize {
        match self {
            Self::Gray => 1,
            _ => 3,
        }
    }

    /// How many samples of brightness a sample of a plane stands for, in a row and in a column. The first plane is 0.
    #[must_use]
    pub const fn step(self, plane: usize) -> (u32, u32) {
        match self {
            Self::Yuv420 if plane > 0 => (2, 2),
            Self::Yuv422 if plane > 0 => (2, 1),
            Self::Yuv440 if plane > 0 => (1, 2),
            Self::Yuv411 if plane > 0 => (4, 1),
            _ => (1, 1),
        }
    }
}
