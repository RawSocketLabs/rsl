//! How pictures are stored and how they are to be shown (RFC 9559 section 5.1.4.1.28).

use alloc::vec::Vec;

use crate::ebml::{Field, Notes};
use crate::encode::Elements;
use crate::{Error, ErrorKind, Id};

/// How pictures are stored and how they are to be shown.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Video {
    /// Width of the coded picture in pixels.
    pub width: u32,

    /// Height of the coded picture in pixels.
    pub height: u32,

    /// `AlphaMode`: 0 by default, 1 if the [codec addition](crate::Element::codec_addition)
    /// contains transparency. Other values are retained as stored.
    pub alpha_mode: u64,

    /// What is not to be shown of it.
    pub crop: Crop,

    /// The size to show the rest at. `None` if the file gives no whole size. What it does give is then in
    /// [`Track::other`](crate::Track::other). If it gives nothing, each pixel is shown as one.
    pub display: Option<Display>,

    /// What its colors mean, if the file says anything about it.
    pub color: Option<Color>,

    /// How to turn it, or wrap it around the viewer.
    pub projection: Option<Projection>,
}

/// Pixels at the edges of a picture that are not to be shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Crop {
    /// Rows at the top.
    pub top: u32,

    /// Rows at the bottom.
    pub bottom: u32,

    /// Columns on the left.
    pub left: u32,

    /// Columns on the right.
    pub right: u32,
}

/// The size to show pictures at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Display {
    /// Width in `unit`.
    pub width: u32,

    /// Height in `unit`.
    pub height: u32,

    /// What the two count.
    pub unit: Unit,
}

/// What a [`Display`] counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unit {
    /// Pixels of the screen.
    #[default]
    Pixels,

    /// Centimeters.
    Centimeters,

    /// Inches.
    Inches,

    /// Nothing: only their ratio counts.
    AspectRatio,

    /// The program that wrote the file did not know.
    Unknown,

    /// A unit this crate has no name for.
    Other(u64),
}

/// What the colors of a picture mean. The numbers are those of ITU-T H.273, in which 2 means that it is not
/// known.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Color {
    /// The colors of its red, green and blue (`ColourPrimaries`).
    pub primaries: u16,

    /// How values stand for light (`TransferCharacteristics`).
    pub transfer: u16,

    /// How brightness and color differences are made from red, green and blue (`MatrixCoefficients`).
    pub matrix: u16,

    /// Which values stand for black and white.
    pub range: ColorRange,

    /// Where the color samples are from left to right, if there are fewer of them than of brightness
    /// (`ChromaSitingHorz`).
    pub across: Siting,

    /// Where they are from top to bottom (`ChromaSitingVert`).
    pub down: Siting,

    /// The brightest pixel of all pictures (`MaxCLL`), in candelas per square meter.
    pub max_light: Option<u32>,

    /// The highest average of a picture (`MaxFALL`), in candelas per square meter.
    pub max_average_light: Option<u32>,

    /// The colors that the screen it was made on could show. What the file gives of an incomplete set is in
    /// [`Track::other`](crate::Track::other).
    pub gamut: Option<Gamut>,

    /// The light that this screen could show. If the file gives only one end of it, that is in
    /// [`Track::other`](crate::Track::other).
    pub luminance: Option<Luminance>,
}

/// Which values stand for black and white.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ColorRange {
    /// The file does not say.
    #[default]
    Unspecified,

    /// Not the lowest and highest ones, as in broadcasting: 16 and 235 if they have 8 bits.
    Limited,

    /// The lowest and highest ones.
    Full,

    /// The matrix and transfer numbers say it.
    ByMatrix,

    /// A range this crate has no name for.
    Other(u64),
}

/// Where the first color sample is, in one direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Siting {
    /// The file does not say.
    #[default]
    Unspecified,

    /// Where the first sample of brightness is.
    First,

    /// Halfway between the first two.
    Half,

    /// A place this crate has no name for.
    Other(u64),
}

/// The colors a screen can show, each as its x and y in the CIE 1931 color space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gamut {
    /// Its red.
    pub red: [f64; 2],

    /// Its green.
    pub green: [f64; 2],

    /// Its blue.
    pub blue: [f64; 2],

    /// Its white.
    pub white: [f64; 2],
}

/// The light a screen can show, in candelas per square meter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Luminance {
    /// Its darkest black.
    pub min: f64,

    /// Its brightest white.
    pub max: f64,
}

/// How to turn a picture, or wrap it around the viewer. The turns are made in the order they are listed here.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Projection {
    /// What it is wrapped around.
    pub shape: Shape,

    /// Degrees clockwise around the axis that points up, from -180 to 180. A flat picture turned by half a
    /// circle is mirrored left to right.
    pub yaw: f64,

    /// Degrees counterclockwise around the axis that points right, from -90 to 90.
    pub pitch: f64,

    /// Degrees counterclockwise around the axis that points forward, from -180 to 180. For a flat picture,
    /// this turns it on the screen.
    pub roll: f64,
}

/// What a picture is wrapped around.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Shape {
    /// Nothing: it is flat.
    #[default]
    Flat,

    /// A sphere, on which columns and rows are longitude and latitude.
    Equirectangular,

    /// A cube.
    Cube,

    /// A mesh that the file describes.
    Mesh,

    /// A shape this crate has no name for.
    Other(u64),
}

impl Video {
    /// Pictures of this size, about which nothing else is known.
    #[must_use]
    pub const fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            alpha_mode: 0,
            crop: Crop {
                top: 0,
                bottom: 0,
                left: 0,
                right: 0,
            },
            display: None,
            color: None,
            projection: None,
        }
    }

    /// Width and height of what is left after cropping. `None` if nothing is.
    #[must_use]
    pub fn cropped(&self) -> Option<(u32, u32)> {
        let Crop {
            top,
            bottom,
            left,
            right,
        } = self.crop;
        let width = self.width.checked_sub(left)?.checked_sub(right)?;
        let height = self.height.checked_sub(top)?.checked_sub(bottom)?;
        (width > 0 && height > 0).then_some((width, height))
    }

    pub(crate) fn read(video: &Field<'_>, notes: &mut Notes) -> Result<Self, Error> {
        let (mut width, mut height, mut color, mut projection) = (None, None, None, None);
        let mut alpha_mode = None;
        let (mut top, mut bottom, mut left, mut right) = (None, None, None, None);
        let (mut shown_width, mut shown_height, mut unit) = (None, None, None);
        let mut size = Vec::new();
        for child in video.children() {
            let child = child?;
            match child.id() {
                // This means the default.
                Id::DISPLAY_WIDTH | Id::DISPLAY_HEIGHT | Id::DISPLAY_UNIT
                    if child.bytes.is_empty() => {}
                Id::ALPHA_MODE => notes.fill(&child, &mut alpha_mode, Field::uint),
                Id::PIXEL_WIDTH => notes.fill(&child, &mut width, Field::nonzero_u32),
                Id::PIXEL_HEIGHT => notes.fill(&child, &mut height, Field::nonzero_u32),
                Id::PIXEL_CROP_TOP => notes.fill_or_default(&child, &mut top, Field::fitting),
                Id::PIXEL_CROP_BOTTOM => notes.fill_or_default(&child, &mut bottom, Field::fitting),
                Id::PIXEL_CROP_LEFT => notes.fill_or_default(&child, &mut left, Field::fitting),
                Id::PIXEL_CROP_RIGHT => notes.fill_or_default(&child, &mut right, Field::fitting),
                Id::DISPLAY_WIDTH => {
                    notes.fill_part(&child, &mut shown_width, Field::nonzero_u32, &mut size);
                }
                Id::DISPLAY_HEIGHT => {
                    notes.fill_part(&child, &mut shown_height, Field::nonzero_u32, &mut size);
                }
                Id::DISPLAY_UNIT => {
                    notes.fill_part(&child, &mut unit, Field::uint, &mut size);
                }
                Id::COLOUR => {
                    let read = Color::read(&child, notes);
                    notes.check(read.and_then(|read| child.set(&mut color, read)));
                }
                Id::PROJECTION => {
                    let read = Projection::read(&child, notes);
                    notes.check(read.and_then(|read| child.set(&mut projection, read)));
                }
                _ => notes.other(child.element),
            }
        }
        let missing = |id| video.element.error(ErrorKind::Missing(id));
        let mut read = Self::new(
            width.ok_or_else(|| missing(Id::PIXEL_WIDTH))?,
            height.ok_or_else(|| missing(Id::PIXEL_HEIGHT))?,
        );
        read.crop = Crop {
            top: top.unwrap_or(0),
            bottom: bottom.unwrap_or(0),
            left: left.unwrap_or(0),
            right: right.unwrap_or(0),
        };
        read.alpha_mode = alpha_mode.unwrap_or(0);
        read.color = color;
        read.projection = projection;
        let unit = unit.map_or(Unit::Pixels, Unit::from);
        // Only pixels have a default, which is what is left after cropping.
        let has_default = unit == Unit::Pixels && shown_width.or(shown_height).is_some();
        let shown = read.cropped().filter(|_| has_default);
        let width = shown_width.or(shown.map(|(width, _)| width));
        let height = shown_height.or(shown.map(|(_, height)| height));
        read.display = width.zip(height).map(|(width, height)| Display {
            width,
            height,
            unit,
        });
        if read.display.is_none() {
            notes.others(size);
        }
        Ok(read)
    }

    /// Writes the element.
    pub(crate) fn write(&self, out: &mut Elements) {
        let mut video = Elements::new();
        video.uint(Id::PIXEL_WIDTH, self.width.into());
        video.uint(Id::PIXEL_HEIGHT, self.height.into());
        for (id, pixels) in [
            (Id::PIXEL_CROP_TOP, self.crop.top),
            (Id::PIXEL_CROP_BOTTOM, self.crop.bottom),
            (Id::PIXEL_CROP_LEFT, self.crop.left),
            (Id::PIXEL_CROP_RIGHT, self.crop.right),
        ] {
            if pixels > 0 {
                video.uint(id, pixels.into());
            }
        }
        if let Some(display) = self.display {
            video.uint(Id::DISPLAY_WIDTH, display.width.into());
            video.uint(Id::DISPLAY_HEIGHT, display.height.into());
            video.uint(Id::DISPLAY_UNIT, display.unit.into());
        }
        if let Some(color) = self.color {
            color.write(&mut video);
        }
        if let Some(projection) = self.projection {
            projection.write(&mut video);
        }
        out.binary(Id::VIDEO, video.as_slice());
    }
}

impl From<u64> for Unit {
    /// From the `DisplayUnit` element's value.
    fn from(stored: u64) -> Self {
        match stored {
            0 => Self::Pixels,
            1 => Self::Centimeters,
            2 => Self::Inches,
            3 => Self::AspectRatio,
            4 => Self::Unknown,
            other => Self::Other(other),
        }
    }
}

impl From<Unit> for u64 {
    fn from(unit: Unit) -> Self {
        match unit {
            Unit::Pixels => 0,
            Unit::Centimeters => 1,
            Unit::Inches => 2,
            Unit::AspectRatio => 3,
            Unit::Unknown => 4,
            Unit::Other(stored) => stored,
        }
    }
}

impl Color {
    /// The number that means "not known".
    const UNSPECIFIED: u16 = 2;

    /// Where the x and y of red, green, blue and white are.
    const GAMUT: [Id; 8] = [
        Id::PRIMARY_R_CHROMATICITY_X,
        Id::PRIMARY_R_CHROMATICITY_Y,
        Id::PRIMARY_G_CHROMATICITY_X,
        Id::PRIMARY_G_CHROMATICITY_Y,
        Id::PRIMARY_B_CHROMATICITY_X,
        Id::PRIMARY_B_CHROMATICITY_Y,
        Id::WHITE_POINT_CHROMATICITY_X,
        Id::WHITE_POINT_CHROMATICITY_Y,
    ];

    /// Colors with these H.273 numbers, about which nothing else is known.
    #[must_use]
    pub const fn new(primaries: u16, transfer: u16, matrix: u16, range: ColorRange) -> Self {
        Self {
            primaries,
            transfer,
            matrix,
            range,
            across: Siting::Unspecified,
            down: Siting::Unspecified,
            max_light: None,
            max_average_light: None,
            gamut: None,
            luminance: None,
        }
    }

    fn read(color: &Field<'_>, notes: &mut Notes) -> Result<Self, Error> {
        let (mut primaries, mut transfer, mut matrix, mut range) = (None, None, None, None);
        let (mut across, mut down) = (None, None);
        let (mut light, mut average, mut screen) = (None, None, None);
        for child in color.children() {
            let child = child?;
            match child.id() {
                Id::PRIMARIES => notes.fill_or_default(&child, &mut primaries, Field::fitting),
                Id::TRANSFER_CHARACTERISTICS => {
                    notes.fill_or_default(&child, &mut transfer, Field::fitting);
                }
                Id::MATRIX_COEFFICIENTS => {
                    notes.fill_or_default(&child, &mut matrix, Field::fitting);
                }
                Id::RANGE => notes.fill_or_default(&child, &mut range, Field::uint),
                Id::CHROMA_SITING_HORZ => notes.fill_or_default(&child, &mut across, Field::uint),
                Id::CHROMA_SITING_VERT => notes.fill_or_default(&child, &mut down, Field::uint),
                Id::MAX_CLL => notes.fill(&child, &mut light, Field::fitting),
                Id::MAX_FALL => notes.fill(&child, &mut average, Field::fitting),
                Id::MASTERING_METADATA => {
                    let read = Self::read_screen(&child, notes);
                    notes.check(read.and_then(|read| child.set(&mut screen, read)));
                }
                _ => notes.other(child.element),
            }
        }
        let (gamut, luminance) = screen.unwrap_or_default();
        Ok(Self {
            across: across.map_or(Siting::Unspecified, Siting::from),
            down: down.map_or(Siting::Unspecified, Siting::from),
            max_light: light,
            max_average_light: average,
            gamut,
            luminance,
            ..Self::new(
                primaries.unwrap_or(Self::UNSPECIFIED),
                transfer.unwrap_or(Self::UNSPECIFIED),
                matrix.unwrap_or(Self::UNSPECIFIED),
                range.map_or(ColorRange::Unspecified, ColorRange::from),
            )
        })
    }

    /// Reads what the screen could show.
    fn read_screen(
        screen: &Field<'_>,
        notes: &mut Notes,
    ) -> Result<(Option<Gamut>, Option<Luminance>), Error> {
        let (mut points, mut min, mut max) = ([None; Self::GAMUT.len()], None, None);
        let (mut gamut_parts, mut luminance_parts) = (Vec::new(), Vec::new());
        for child in screen.children() {
            let child = child?;
            let id = child.id();
            if let Some(point) = Self::GAMUT.iter().position(|&known| known == id) {
                let slot = &mut points[point];
                notes.fill_part(&child, slot, Field::chromaticity, &mut gamut_parts);
                continue;
            }
            match id {
                Id::LUMINANCE_MIN => {
                    notes.fill_part(&child, &mut min, Field::not_negative, &mut luminance_parts);
                }
                Id::LUMINANCE_MAX => {
                    notes.fill_part(&child, &mut max, Field::not_negative, &mut luminance_parts);
                }
                _ => notes.other(child.element),
            }
        }
        let gamut = Gamut::complete(points);
        if gamut.is_none() {
            notes.others(gamut_parts);
        }
        let luminance = min.zip(max).map(|(min, max)| Luminance { min, max });
        if luminance.is_none() {
            notes.others(luminance_parts);
        }
        Ok((gamut, luminance))
    }

    fn write(&self, out: &mut Elements) {
        let mut color = Elements::new();
        color.uint(Id::MATRIX_COEFFICIENTS, self.matrix.into());
        color.uint(Id::RANGE, self.range.into());
        color.uint(Id::TRANSFER_CHARACTERISTICS, self.transfer.into());
        color.uint(Id::PRIMARIES, self.primaries.into());
        for (id, siting) in [
            (Id::CHROMA_SITING_HORZ, self.across),
            (Id::CHROMA_SITING_VERT, self.down),
        ] {
            if siting != Siting::Unspecified {
                color.uint(id, siting.into());
            }
        }
        if let Some(light) = self.max_light {
            color.uint(Id::MAX_CLL, light.into());
        }
        if let Some(light) = self.max_average_light {
            color.uint(Id::MAX_FALL, light.into());
        }
        let mut screen = Elements::new();
        if let Some(gamut) = &self.gamut {
            let points = [gamut.red, gamut.green, gamut.blue, gamut.white];
            for (&id, value) in Self::GAMUT.iter().zip(points.into_iter().flatten()) {
                screen.float(id, value);
            }
        }
        if let Some(luminance) = &self.luminance {
            screen.float(Id::LUMINANCE_MAX, luminance.max);
            screen.float(Id::LUMINANCE_MIN, luminance.min);
        }
        if screen.len() > 0 {
            color.binary(Id::MASTERING_METADATA, screen.as_slice());
        }
        out.binary(Id::COLOUR, color.as_slice());
    }
}

impl Gamut {
    /// From x and y of each, in the order they have here. `None` if one is missing.
    fn complete(points: [Option<f64>; 8]) -> Option<Self> {
        let [
            red_x,
            red_y,
            green_x,
            green_y,
            blue_x,
            blue_y,
            white_x,
            white_y,
        ] = points;
        Some(Self {
            red: [red_x?, red_y?],
            green: [green_x?, green_y?],
            blue: [blue_x?, blue_y?],
            white: [white_x?, white_y?],
        })
    }
}

impl From<u64> for Siting {
    /// From the value of a `ChromaSiting` element.
    fn from(stored: u64) -> Self {
        match stored {
            0 => Self::Unspecified,
            1 => Self::First,
            2 => Self::Half,
            other => Self::Other(other),
        }
    }
}

impl From<Siting> for u64 {
    fn from(siting: Siting) -> Self {
        match siting {
            Siting::Unspecified => 0,
            Siting::First => 1,
            Siting::Half => 2,
            Siting::Other(stored) => stored,
        }
    }
}

impl From<u64> for ColorRange {
    /// From the `Range` element's value.
    fn from(stored: u64) -> Self {
        match stored {
            0 => Self::Unspecified,
            1 => Self::Limited,
            2 => Self::Full,
            3 => Self::ByMatrix,
            other => Self::Other(other),
        }
    }
}

impl From<ColorRange> for u64 {
    fn from(range: ColorRange) -> Self {
        match range {
            ColorRange::Unspecified => 0,
            ColorRange::Limited => 1,
            ColorRange::Full => 2,
            ColorRange::ByMatrix => 3,
            ColorRange::Other(stored) => stored,
        }
    }
}

impl Projection {
    fn read(projection: &Field<'_>, notes: &mut Notes) -> Result<Self, Error> {
        let (mut shape, mut yaw, mut pitch, mut roll) = (None, None, None, None);
        for child in projection.children() {
            let child = child?;
            match child.id() {
                Id::PROJECTION_TYPE => notes.fill_or_default(&child, &mut shape, Field::uint),
                Id::PROJECTION_POSE_YAW => {
                    notes.fill_or_default(&child, &mut yaw, Field::half_circle);
                }
                Id::PROJECTION_POSE_PITCH => {
                    notes.fill_or_default(&child, &mut pitch, Field::quarter_circle);
                }
                Id::PROJECTION_POSE_ROLL => {
                    notes.fill_or_default(&child, &mut roll, Field::half_circle);
                }
                _ => notes.other(child.element),
            }
        }
        Ok(Self {
            shape: shape.map_or(Shape::Flat, Shape::from),
            yaw: yaw.unwrap_or(0.0),
            pitch: pitch.unwrap_or(0.0),
            roll: roll.unwrap_or(0.0),
        })
    }

    fn write(&self, out: &mut Elements) {
        let mut projection = Elements::new();
        projection.uint(Id::PROJECTION_TYPE, self.shape.into());
        projection.float(Id::PROJECTION_POSE_YAW, self.yaw);
        projection.float(Id::PROJECTION_POSE_PITCH, self.pitch);
        projection.float(Id::PROJECTION_POSE_ROLL, self.roll);
        out.binary(Id::PROJECTION, projection.as_slice());
    }
}

impl From<u64> for Shape {
    /// From the `ProjectionType` element's value.
    fn from(stored: u64) -> Self {
        match stored {
            0 => Self::Flat,
            1 => Self::Equirectangular,
            2 => Self::Cube,
            3 => Self::Mesh,
            other => Self::Other(other),
        }
    }
}

impl From<Shape> for u64 {
    fn from(shape: Shape) -> Self {
        match shape {
            Shape::Flat => 0,
            Shape::Equirectangular => 1,
            Shape::Cube => 2,
            Shape::Mesh => 3,
            Shape::Other(stored) => stored,
        }
    }
}
