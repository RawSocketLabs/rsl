//! How an MP4 file shows pictures, put in the terms of Matroska.

use std::ops::{BitAnd, Shr};

use media_isobmff::{Atom, Code, Entry, Movie, Track};
use media_matroska::{
    Color, ColorRange, Crop, Display, Gamut, Luminance, Projection, Siting, Unit, Video,
};

use crate::{Codec, Refusal};

/// How the pictures of a track are stored and shown.
#[derive(Debug, PartialEq)]
pub(crate) struct Look {
    pub(crate) video: Video,

    /// Offsets of the atoms in the sample entry that all of this is from.
    pub(crate) used: Vec<u64>,

    /// Whether they are also shown larger or smaller, which Matroska leaves to the player.
    pub(crate) is_scaled: bool,

    /// How wide and how high a pixel is, if `entry` says so. In [`Video::display`] this is rounded to whole pixels.
    pub(crate) aspect: Option<[u32; 2]>,
}

/// The first two rows and columns of a matrix, in 65,536ths. A point is a row to the left of it, and the axes
/// go right and down.
#[derive(Clone, Copy, Debug)]
struct Matrix([i64; 4]);

impl Look {
    /// Says how `entry`, one of `track`, is shown.
    pub(crate) fn of(entry: &Entry, track: &Track, movie: &Movie) -> Result<Self, Refusal> {
        let stored = entry
            .video
            .filter(|video| video.width > 0 && video.height > 0);
        let stored = stored.ok_or_else(|| Refusal::Setup("video".into()))?;
        let mut look = Self {
            video: Video::new(stored.width.into(), stored.height.into()),
            used: Vec::new(),
            is_scaled: false,
            aspect: None,
        };
        let mut known = Vec::new();
        for atom in &entry.atoms {
            // The first of each kind counts.
            if known.contains(&atom.code) {
                continue;
            }
            let is_used = match (&atom.code.0, Self::body(entry, atom)) {
                (b"pasp", Some(body)) => {
                    let numbers = Self::numbers(body);
                    look.aspect = numbers.filter(|numbers: &[u32; 2]| !numbers.contains(&0));
                    look.aspect.is_some()
                }
                (b"clap", Some(body)) => look.crop(body),
                (b"colr", Some(body)) => look.color(body),
                (b"mdcv", Some(body)) => look.gamut(body),
                (b"clli", Some(body)) => look.light(body),
                _ => false,
            };
            if is_used {
                known.push(atom.code);
                look.used.push(atom.at);
            }
        }
        if matches!(Codec::of_entry(entry), Codec::Vp8 | Codec::Vp9) {
            look.color_of_vp9(entry);
        }
        look.display(track);
        look.turn(track, movie)?;
        Ok(look)
    }

    fn body<'a>(entry: &'a Entry, atom: &Atom) -> Option<&'a [u8]> {
        let from = |at: u64| usize::try_from(at.checked_sub(entry.atom.body.start)?).ok();
        entry
            .bytes
            .get(from(atom.body.start)?..from(atom.body.end)?)
    }

    /// The first numbers of an atom that is made of them.
    fn numbers<const N: usize>(body: &[u8]) -> Option<[u32; N]> {
        let (words, _) = body.as_chunks::<4>();
        let words = words.first_chunk::<N>()?;
        Some(words.map(u32::from_be_bytes))
    }

    /// The same for smaller ones.
    fn small_numbers<const N: usize>(body: &[u8]) -> Option<[u16; N]> {
        let (words, _) = body.as_chunks::<2>();
        let words = words.first_chunk::<N>()?;
        Some(words.map(u16::from_be_bytes))
    }

    /// `clap` has the size of what is shown and how far its middle is from that of the picture, each as a
    /// fraction. Matroska can only leave out whole rows and columns.
    fn crop(&mut self, body: &[u8]) -> bool {
        let Some(
            [
                width,
                width_parts,
                height,
                height_parts,
                x,
                x_parts,
                y,
                y_parts,
            ],
        ) = Self::numbers(body)
        else {
            return false;
        };
        let columns = Self::cut_off(self.video.width, [width, width_parts], [x, x_parts]);
        let rows = Self::cut_off(self.video.height, [height, height_parts], [y, y_parts]);
        let (Some((left, right)), Some((top, bottom))) = (columns, rows) else {
            return false;
        };
        self.video.crop = Crop {
            top,
            bottom,
            left,
            right,
        };
        true
    }

    /// How much is left out before and after, if that is whole.
    fn cut_off(all: u32, shown: [u32; 2], offset: [u32; 2]) -> Option<(u32, u32)> {
        let [shown, shown_parts] = shown.map(i128::from);
        let [offset, offset_parts] = offset.map(|number| i128::from(number.cast_signed()));
        if shown_parts == 0 || offset_parts <= 0 {
            return None;
        }
        // Twice what is before, on the common denominator.
        let parts = shown_parts * offset_parts;
        let left_out = i128::from(all) * parts - shown * offset_parts;
        let before = left_out + 2 * offset * shown_parts;
        let after = left_out - 2 * offset * shown_parts;
        let is_whole = before % (2 * parts) == 0 && after % (2 * parts) == 0;
        let whole = |twice: i128| u32::try_from(twice / (2 * parts)).ok();
        (is_whole && shown > 0).then(|| Some((whole(before)?, whole(after)?)))?
    }

    /// The colors, if nothing said them before.
    fn set_color(&mut self, numbers: [u16; 3], range: ColorRange) -> bool {
        let color = self.colors();
        let is_first = (color.primaries, color.transfer, color.matrix) == (2, 2, 2);
        if is_first {
            [color.primaries, color.transfer, color.matrix] = numbers;
            color.range = range;
        }
        is_first
    }

    /// What is known of the colors. 2 stands for what is not, in every one of the three lists.
    fn colors(&mut self) -> &mut Color {
        let color = &mut self.video.color;
        color.get_or_insert(Color::new(2, 2, 2, ColorRange::Unspecified))
    }

    /// `colr` has numbers, or a profile for which Matroska has no place.
    fn color(&mut self, body: &[u8]) -> bool {
        Self::read_color(body).is_some_and(|(numbers, range)| self.set_color(numbers, range))
    }

    fn read_color(body: &[u8]) -> Option<([u16; 3], ColorRange)> {
        let (kind, numbers) = body.split_first_chunk()?;
        let range = match (kind, numbers.get(6)) {
            (b"nclx", Some(flags)) if flags.bitand(0x80) != 0 => ColorRange::Full,
            (b"nclx", Some(_)) => ColorRange::Limited,
            (b"nclc", _) => ColorRange::Unspecified,
            _ => return None,
        };
        Some((Self::small_numbers(numbers)?, range))
    }

    /// The numbers for colors that `entry` has in `colr`.
    pub(crate) fn color_of(entry: &Entry) -> Option<Color> {
        let mut atoms = entry.atoms.iter().filter(|atom| atom.code.0 == *b"colr");
        let ([primaries, transfer, matrix], range) =
            atoms.find_map(|atom| Self::read_color(Self::body(entry, atom)?))?;
        Some(Color::new(primaries, transfer, matrix, range))
    }

    /// `vpcC` has them for VP9.
    fn color_of_vp9(&mut self, entry: &Entry) {
        if let Some(&[1, _, _, _, _, _, format, primaries, transfer, matrix, ..]) =
            entry.get(Code(*b"vpcC"))
        {
            let numbers = [primaries, transfer, matrix].map(u16::from);

            // Each field fills a gap in colr. The range flag is meaningful even
            // when none of the three color numbers is known.
            let color = self.colors();
            for (field, number) in [&mut color.primaries, &mut color.transfer, &mut color.matrix]
                .into_iter()
                .zip(numbers)
            {
                if *field == 2 {
                    *field = number;
                }
            }
            if color.range == ColorRange::Unspecified {
                color.range = if format.bitand(1) == 1 {
                    ColorRange::Full
                } else {
                    ColorRange::Limited
                };
            }

            // Those of color are halfway between two rows. Otherwise they are where players expect them.
            if format.shr(1_u32).bitand(0b111) == 0 {
                (color.across, color.down) = (Siting::First, Siting::Half);
            }
        }
    }

    /// `mdcv`: green, blue, red and white in 50,000ths, then the brightest and darkest in 10,000ths.
    fn gamut(&mut self, body: &[u8]) -> bool {
        let points = Self::small_numbers::<8>(body);
        let light = body.get(16..).and_then(Self::numbers);
        let (Some(points), Some(light)) = (points, light) else {
            return false;
        };
        let [green, blue, red, white] = [0, 2, 4, 6]
            .map(|at| [points[at], points[at + 1]].map(|part: u16| f64::from(part) / 50_000.0));
        let [max, min] = light.map(|light: u32| f64::from(light) / 10_000.0);
        let color = self.colors();
        color.gamut = Some(Gamut {
            red,
            green,
            blue,
            white,
        });
        color.luminance = Some(Luminance { min, max });
        true
    }

    /// `clli`: the brightest pixel and the brightest picture. Zero is for what is not known.
    fn light(&mut self, body: &[u8]) -> bool {
        let Some([pixel, picture]) = Self::small_numbers(body) else {
            return false;
        };
        let known = |light: u16| Some(u32::from(light)).filter(|&light| light > 0);
        let color = self.colors();
        (color.max_light, color.max_average_light) = (known(pixel), known(picture));
        true
    }

    /// Sets the size to show pictures at, unless their pixels are square. If the shape of a pixel is not
    /// known, the size of the track says it.
    fn display(&mut self, track: &Track) {
        let Some((width, height)) = self.video.cropped() else {
            return;
        };
        let stored = f64::from(width) / f64::from(height);
        let shown = if let Some([across, down]) = self.aspect {
            stored * f64::from(across) / f64::from(down)
        } else if track.width > 0.0 && track.height > 0.0 {
            track.width / track.height
        } else {
            stored
        };
        // Nothing is made smaller, so that no detail is lost.
        let (wide, high) = if shown >= stored {
            (f64::from(height) * shown, f64::from(height))
        } else {
            (f64::from(width), f64::from(width) / shown)
        };
        let is_other = |shown: f64, stored: u32| (shown - f64::from(stored)).abs() >= 1.0;
        let is_countable = wide.max(high) < f64::from(u32::MAX);
        if is_countable && (is_other(wide, width) || is_other(high, height)) {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "it is above zero and was found to be below the maximum"
            )]
            let whole = |size: f64| size.round() as u32;
            self.video.display = Some(Display {
                width: whole(wide),
                height: whole(high),
                unit: Unit::Pixels,
            });
        }
    }

    /// Sets how pictures are turned.
    fn turn(&mut self, track: &Track, movie: &Movie) -> Result<(), Refusal> {
        let matrix = Matrix::of(&track.matrix).times(Matrix::of(&movie.matrix));
        let (is_mirrored, roll, scale) = matrix.turn().ok_or(Refusal::Placement)?;
        self.is_scaled = scale != Matrix::ONE;
        if is_mirrored || roll != 0.0 {
            let mut projection = Projection::default();
            projection.yaw = if is_mirrored { 180.0 } else { 0.0 };
            projection.roll = roll;
            self.video.projection = Some(projection);
        }
        Ok(())
    }
}

impl Matrix {
    const ONE: i64 = 1 << 16;

    /// One that is all zeros would show nothing. Programs that write it mean that nothing is to be changed.
    fn of(stored: &[i32; 9]) -> Self {
        let &[a, b, _, c, d, ..] = stored;
        let matrix = [a, b, c, d].map(i64::from);
        Self(if matrix == [0; 4] {
            [Self::ONE, 0, 0, Self::ONE]
        } else {
            matrix
        })
    }

    /// This, and then the other.
    fn times(self, other: Self) -> Self {
        // Row by column. A sum of two products can be 2^63.
        let part = |row: usize, column: usize| {
            let product =
                |by: usize| i128::from(self.0[2 * row + by]) * i128::from(other.0[2 * by + column]);
            let sum = (product(0) + product(1)) / i128::from(Self::ONE);
            i64::try_from(sum).unwrap_or(i64::MAX)
        };
        Self([part(0, 0), part(0, 1), part(1, 0), part(1, 1)])
    }

    /// Whether left and right are swapped, by how many degrees it is turned counterclockwise after that, and
    /// how much larger it gets. `None` if it is anything else, such as a turn by another angle.
    fn turn(self) -> Option<(bool, f64, i64)> {
        let [a, b, c, d] = self.0;
        let is_mirrored = i128::from(a) * i128::from(d) < i128::from(b) * i128::from(c);
        let (a, b) = if is_mirrored {
            (a.checked_neg()?, b.checked_neg()?)
        } else {
            (a, b)
        };
        if a != d || b.checked_neg()? != c {
            return None;
        }
        match (a, b) {
            (scale @ 1.., 0) => Some((is_mirrored, 0.0, scale)),
            // Down is where right was, which is clockwise.
            (0, scale @ 1..) => Some((is_mirrored, -90.0, scale)),
            (scale @ ..=-1, 0) => Some((is_mirrored, 180.0, -scale)),
            (0, scale @ ..=-1) => Some((is_mirrored, 90.0, -scale)),
            _ => None,
        }
    }
}
