//! How a Matroska file shows pictures, put in the terms of MP4.

use std::ops::{Neg, Shr};

use media_isobmff::{Code, NewEntry, NewTrack, Track as Mp4Track};
use media_matroska::{Color, ColorRange, Id, Projection, Shape, Unit, Video};

use crate::exact::Exact;

/// How large the pictures of a track are shown, how they are turned, and what else is said of them.
#[derive(Debug)]
pub(super) struct Look {
    /// In pixels before they are turned.
    size: [f64; 2],

    /// In the terms of [`Mp4Track::matrix`].
    matrix: [i32; 9],

    /// What is not in the new file.
    pub(super) lost: Vec<Id>,

    /// Whether the new file says that not all values are used for colors, which nothing in the source does.
    pub(super) is_range_assumed: bool,
}

impl Look {
    /// Tells `entry` how to show the pictures. `is_full` is whether they say that colors use all values.
    /// `None` if nothing is left of them after the crop.
    pub(super) fn of(video: &Video, is_full: Option<bool>, entry: &mut NewEntry) -> Option<Self> {
        let (width, height) = video.cropped()?;
        let mut look = Self {
            size: [width.into(), height.into()],
            matrix: Mp4Track::UPRIGHT,
            lost: Vec::new(),
            is_range_assumed: false,
        };
        if (width, height) != (video.width, video.height) {
            let crop = &video.crop;
            // How far the middle is from that of the whole picture, in halves.
            let across = Self::between(crop.left, crop.right);
            let down = Self::between(crop.top, crop.bottom);
            let numbers = [[width, 1], [height, 1], [across, 2], [down, 2]];
            entry.push(Code(*b"clap"), &Self::bytes(numbers.as_flattened()));
        }
        look.display(video, entry);
        if let Some(color) = &video.color {
            look.color(color, is_full, entry);
        }
        if let Some(projection) = &video.projection {
            look.turn(projection);
        }
        Some(look)
    }

    /// Tells `track` where to show them.
    pub(super) const fn place(&self, track: &mut NewTrack) {
        [track.width, track.height] = self.size;
        track.matrix = self.matrix;
    }

    fn bytes(numbers: &[u32]) -> Vec<u8> {
        numbers.iter().flat_map(|part| part.to_be_bytes()).collect()
    }

    /// `more - less` as MP4 stores a number that may be below zero. The crop is smaller than the picture, whose
    /// size fits into 16 bits.
    const fn between(more: u32, less: u32) -> u32 {
        more.wrapping_sub(less)
    }

    /// Sets the size that they are shown at, and the shape of a pixel.
    fn display(&mut self, video: &Video, entry: &mut NewEntry) {
        let (Some(display), Some((width, height))) = (&video.display, video.cropped()) else {
            return;
        };
        if matches!(display.unit, Unit::Unknown | Unit::Other(_)) {
            self.lost.push(Id::DISPLAY_UNIT);
            return;
        }
        if display.width == 0 || display.height == 0 {
            return;
        }
        let across = u128::from(display.width) * u128::from(height);
        let down = u128::from(display.height) * u128::from(width);
        let divisor = Exact::common_divisor(across, down);
        let (mut across, mut down) = (across / divisor, down / divisor);
        while across.max(down) > u32::MAX.into() {
            (across, down) = (across.shr(1_u32), down.shr(1_u32));
        }
        let shape = [across, down].map(|part| u32::try_from(part).unwrap_or(u32::MAX).max(1));
        let [across, down] = shape;
        if across != down {
            entry.push(Code(*b"pasp"), &Self::bytes(&shape));
        }
        // There is no room for more in the track.
        let largest = u32::from(u16::MAX);
        let shown = f64::from(width) * f64::from(across) / f64::from(down);
        if display.unit == Unit::Pixels && display.width.max(display.height) <= largest {
            self.size = [display.width.into(), display.height.into()];
        } else if shown <= largest.into() {
            self.size[0] = shown;
        }
    }

    fn color(&mut self, color: &Color, is_full: Option<bool>, entry: &mut NewEntry) {
        let numbers = [color.primaries, color.transfer, color.matrix];
        let is_full = match color.range {
            ColorRange::Full => Some(true),
            ColorRange::Limited => Some(false),
            _ => is_full,
        };
        if matches!(color.range, ColorRange::ByMatrix | ColorRange::Other(_)) {
            self.lost.push(Id::RANGE);
        }
        // 2 stands for what is not known, in every one of the three lists. There is no such value for the range.
        if numbers != [2; 3] || color.range == ColorRange::Full {
            self.is_range_assumed = is_full.is_none();
            let numbers = numbers.iter().flat_map(|part| part.to_be_bytes());
            let mut body: Vec<_> = b"nclx".iter().copied().chain(numbers).collect();
            body.push(if is_full == Some(true) { 0x80 } else { 0 });
            entry.push(Code(*b"colr"), &body);
        }
        if color.gamut.is_some() || color.luminance.is_some() {
            match Self::mastering(color) {
                Some(body) => entry.push(Code(*b"mdcv"), &body),
                None => self.lost.push(Id::MASTERING_METADATA),
            }
        }
        if color.max_light.is_some() || color.max_average_light.is_some() {
            // Zero is for what is not known.
            let light = [color.max_light, color.max_average_light];
            let [pixel, picture] = light.map(|light| u16::try_from(light.unwrap_or(0)));
            if let (Ok(pixel), Ok(picture)) = (pixel, picture) {
                let body = [pixel.to_be_bytes(), picture.to_be_bytes()];
                entry.push(Code(*b"clli"), body.as_flattened());
            } else {
                self.lost.push(Id::MAX_CLL);
            }
        }
    }

    /// The contents of `mdcv`, which has room for all of it or nothing: green, blue, red and white in 50,000ths,
    /// then the brightest and darkest in 10,000ths.
    fn mastering(color: &Color) -> Option<Vec<u8>> {
        let (gamut, luminance) = (color.gamut.as_ref()?, color.luminance.as_ref()?);
        let points = [gamut.green, gamut.blue, gamut.red, gamut.white];
        let mut body = Vec::with_capacity(24);
        for part in points.as_flattened() {
            let part = u16::try_from(Self::whole(part * 50_000.0)?).ok()?;
            body.extend(part.to_be_bytes());
        }
        for light in [luminance.max, luminance.min] {
            body.extend(Self::whole(light * 10_000.0)?.to_be_bytes());
        }
        Some(body)
    }

    /// The nearest whole number, if there is room for it.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "it is within the limits of the type"
    )]
    fn whole(number: f64) -> Option<u32> {
        let whole = number.round();
        (0.0..=f64::from(u32::MAX))
            .contains(&whole)
            .then_some(whole as u32)
    }

    /// Sets how they are turned. MP4 can do so by quarters of a circle here, and swap left and right.
    fn turn(&mut self, projection: &Projection) {
        let is_flat = projection.shape == Shape::Flat && Self::is_same(projection.pitch, 0.0);
        let is_mirrored = Self::is_same(projection.yaw.abs(), 180.0);
        let is_upright = is_mirrored || Self::is_same(projection.yaw, 0.0);
        let matrix = Self::matrix(projection.roll, is_mirrored, self.size);
        match matrix.filter(|_| is_flat && is_upright) {
            Some(matrix) => self.matrix = matrix,
            None => self.lost.push(Id::PROJECTION),
        }
    }

    /// Whether two angles are the same, but for how they were rounded.
    fn is_same(one: f64, other: f64) -> bool {
        (one - other).abs() < 1e-6
    }

    /// `roll` counts degrees counterclockwise. Left and right are swapped before that. What is shown then has its
    /// top left corner where it was.
    fn matrix(roll: f64, is_mirrored: bool, size: [f64; 2]) -> Option<[i32; 9]> {
        // Where a row and a column of the picture go: so much to the right, and so much down.
        const TURNS: [(f64, [i32; 2]); 5] = [
            (0.0, [1, 0]),
            (90.0, [0, -1]),
            (180.0, [-1, 0]),
            (270.0, [0, 1]),
            // Rounding can lead here.
            (360.0, [1, 0]),
        ];
        let roll = roll.rem_euclid(360.0);
        let mut turns = TURNS.iter();
        let &(_, row) = turns.find(|&&(turn, _)| Self::is_same(roll, turn))?;
        let column = [-row[1], row[0]];
        let row = if is_mirrored { row.map(i32::neg) } else { row };

        let one = Mp4Track::UPRIGHT[0];
        let [width, height] = size.map(|size| Self::whole(size * f64::from(one)).map(i64::from));
        let (width, height) = (width?, height?);
        // Corners that would be at less than zero are moved there.
        let back = |axis: usize| {
            let of_row = i64::from(row[axis].min(0)) * width;
            let of_column = i64::from(column[axis].min(0)) * height;
            i32::try_from(-(of_row + of_column)).ok()
        };
        let [right, down] = row.map(|part| part * one);
        let [column_right, column_down] = column.map(|part| part * one);
        let last = Mp4Track::UPRIGHT[8];
        Some([
            right,
            down,
            0,
            column_right,
            column_down,
            0,
            back(0)?,
            back(1)?,
            last,
        ])
    }
}
