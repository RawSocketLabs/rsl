//! What color profiles in image files say (ICC.1:2022).

use crate::render::curve::Curve;
use crate::render::matrix::Matrix;
use crate::{Color, Range};

/// A color profile.
#[derive(Clone, Copy)]
struct Profile<'a> {
    /// All of it.
    bytes: &'a [u8],

    /// Where things are in it, in 12 bytes for each (section 7.3).
    tags: &'a [[u8; 12]],
}

/// How the values of one channel stand for light (sections 10.6 and 10.18).
enum Response<'a> {
    /// Light at even distances, from black to white. There are at least two.
    Table(&'a [[u8; 2]]),

    /// A power, and a straight line below it.
    Function(Function),
}

/// Function 4 of table 68, which the others are special cases of.
struct Function {
    /// `g`, the power itself.
    power: f64,

    /// `a`, which the value is multiplied with before.
    factor: f64,

    /// `b`, which is added to that.
    offset: f64,

    /// `d`, the value from which on this counts, and not the line.
    start: f64,

    /// `e`, which is added after the power.
    above: f64,

    /// `c`, which the values of the line are multiplied with.
    slope: f64,

    /// `f`, which is added to those.
    below: f64,
}

impl Color {
    /// What a color profile (ICC) in an image file means in the numbers of H.273.
    ///
    /// A profile describes its colors itself, and only some newer ones also have such numbers. For others this looks
    /// which known primaries and transfer it describes, so closely that nobody sees a difference: sRGB, Display P3, BT.2020
    /// and others, with light by the curve of sRGB or as a power of 2.2, 2.8 or 1.
    ///
    /// What is something else or damaged stays [`UNSPECIFIED`](Self::UNSPECIFIED), as the primaries of Adobe RGB, which
    /// have no number. So do those of a profile for gray images, which has none. The matrix and the range are never known,
    /// as they are up to the image.
    #[must_use]
    pub fn of_profile(profile: &[u8]) -> Self {
        let Some(profile) = Profile::new(profile) else {
            return Self::UNKNOWN;
        };
        let colors = &profile.bytes[16..20];
        let (primaries, transfer) = match (colors, &profile.bytes[20..24]) {
            (b"RGB ", b"XYZ ") => (
                profile.primaries(),
                profile.transfer(&[*b"rTRC", *b"gTRC", *b"bTRC"]),
            ),
            (b"GRAY", b"XYZ ") => (None, profile.transfer(&[*b"kTRC"])),
            _ => (None, None),
        };
        let described = Self {
            primaries: primaries.unwrap_or(Self::UNSPECIFIED),
            transfer: transfer.unwrap_or(Self::UNSPECIFIED),
            matrix: Self::UNSPECIFIED,
            range: Range::Unspecified,
        };
        // Others can't have the numbers (section 9.2.17).
        let numbers = match colors {
            b"RGB " | b"YCbr" | b"XYZ " => profile.numbers(),
            _ => None,
        };
        // HDR can't be described in the other way, so what is there then is something close to it.
        numbers.unwrap_or(Self::UNKNOWN).or(described)
    }
}

impl<'a> Profile<'a> {
    /// Bytes of its header (section 7.2).
    const HEADER: usize = 128;

    /// The white that profiles relate all light to (section 7.2.16).
    const WHITE: [f64; 3] = [0.9642, 1.0, 0.8249];

    /// How far a primary may be from a known one, compared with the brightness of white. The profiles of several programs
    /// differ by a tenth of this from the numbers of H.273, and the nearest two known ones differ by ten times as much.
    const NEAR: f64 = 0.002;

    fn new(bytes: &'a [u8]) -> Option<Self> {
        let (header, rest) = bytes.split_at_checked(Self::HEADER)?;
        let (&count, rest) = rest.split_first_chunk::<4>()?;
        let count = usize::try_from(u32::from_be_bytes(count)).ok()?;
        let tags = rest.as_chunks::<12>().0.get(..count)?;
        (&header[36..40] == b"acsp").then_some(Self { bytes, tags })
    }

    /// What follows the name and the four empty bytes of the data for `tag`, if that is of this `kind`.
    fn find(&self, tag: [u8; 4], kind: [u8; 4]) -> Option<&'a [u8]> {
        let entry = self.tags.iter().find(|entry| entry.starts_with(&tag))?;
        let number = |at: usize| {
            let bytes = *entry[at..].first_chunk()?;
            usize::try_from(u32::from_be_bytes(bytes)).ok()
        };
        let data = self.bytes.get(number(4)?..)?.get(..number(8)?)?;
        data.strip_prefix(&kind)?.get(4..)
    }

    /// The numbers of H.273 for the primaries and the transfer, if it says them (section 10.3). Those that mean nothing
    /// so far are not known.
    fn numbers(&self) -> Option<Color> {
        let &[primaries, transfer, ..] = self.find(*b"cicp", *b"cicp")? else {
            return None;
        };
        let known = |number, is_known| {
            if is_known { number } else { Color::UNSPECIFIED }
        };
        Some(Color {
            primaries: known(primaries, matches!(primaries, 1 | 4..=12 | 22)),
            transfer: known(transfer, matches!(transfer, 1 | 4..=18)),
            ..Color::UNKNOWN
        })
    }

    /// The number of the primaries that it describes (section F.3).
    ///
    /// Some profiles also have tables that are more exact (`A2B0`). Those aren't read.
    fn primaries(&self) -> Option<u8> {
        let mut columns = [[0.0; 3]; 3];
        for (column, tag) in columns.iter_mut().zip([*b"rXYZ", *b"gXYZ", *b"bXYZ"]) {
            *column = fixed(self.find(tag, *b"XYZ ")?)?;
        }
        let distance = |number: u8| {
            let known = Matrix::of_primaries_under(number, Self::WHITE)?;
            let both = known
                .turned()
                .0
                .into_iter()
                .flatten()
                .zip(columns.into_iter().flatten());
            Some(both.fold(0.0, |most, (known, own)| {
                f64::max(most, (known - own).abs())
            }))
        };
        let near = (0..=u8::MAX).filter_map(|number| Some((number, distance(number)?)));
        let (number, distance) = near.min_by(|(_, one), (_, other)| one.total_cmp(other))?;
        (distance < Self::NEAR).then_some(number)
    }

    /// The number of the transfer that all these channels have.
    fn transfer(&self, tags: &[[u8; 4]]) -> Option<u8> {
        [13, 4, 5, 8].into_iter().find(|&number| {
            let curve = Curve::new(number);
            tags.iter().all(|&tag| {
                let response = self.response(tag);
                response
                    .zip(curve)
                    .is_some_and(|(response, curve)| response.is_near(curve))
            })
        })
    }

    /// How the values of a channel stand for light.
    fn response(&self, tag: [u8; 4]) -> Option<Response<'a>> {
        let Some(data) = self.find(tag, *b"curv") else {
            return Function::read(self.find(tag, *b"para")?).map(Response::Function);
        };
        let (&count, data) = data.split_first_chunk::<4>()?;
        let count = usize::try_from(u32::from_be_bytes(count)).ok()?;
        Some(match data.as_chunks::<2>().0.get(..count)? {
            [] => Response::Function(Function::new(1.0)),
            &[power] => {
                Response::Function(Function::new(f64::from(u16::from_be_bytes(power)) / 256.0))
            }
            entries => Response::Table(entries),
        })
    }
}

impl Function {
    /// Light is the value to this power.
    const fn new(power: f64) -> Self {
        Self {
            power,
            factor: 1.0,
            offset: 0.0,
            start: 0.0,
            above: 0.0,
            slope: 0.0,
            below: 0.0,
        }
    }

    /// The function in the data of a tag, which starts with its number.
    fn read(data: &[u8]) -> Option<Self> {
        let (&kind, data) = data.split_first_chunk::<2>()?;
        let data = data.get(2..)?;
        // Those that begin where the power is 0 have nothing below that but what is added.
        let from_zero = |[power, factor, offset]: [f64; 3], added| Self {
            factor,
            offset,
            start: -offset / factor,
            above: added,
            below: added,
            ..Self::new(power)
        };
        let with_line = |[power, factor, offset, slope, start]: [f64; 5],
                         [above, below]: [f64; 2]| Self {
            power,
            factor,
            offset,
            start,
            above,
            slope,
            below,
        };
        Some(match u16::from_be_bytes(kind) {
            0 => {
                let [power] = fixed(data)?;
                Self::new(power)
            }
            1 => from_zero(fixed(data)?, 0.0),
            2 => {
                let [added] = fixed(data.get(12..)?)?;
                from_zero(fixed(data)?, added)
            }
            3 => with_line(fixed(data)?, [0.0; 2]),
            4 => with_line(fixed(data)?, fixed(data.get(20..)?)?),
            _ => return None,
        })
    }

    /// The light of a value from 0 to 1.
    fn light(&self, value: f64) -> f64 {
        let light = if value >= self.start {
            libm::pow(self.factor * value + self.offset, self.power) + self.above
        } else {
            self.slope * value + self.below
        };
        light.clamp(0.0, 1.0)
    }
}

impl Response<'_> {
    /// The light of a value from 0 to 1.
    fn light(&self, value: f64) -> f64 {
        match self {
            Self::Table(entries) => {
                let last = entries.len() - 1;
                #[expect(clippy::cast_precision_loss, reason = "a table is not that long")]
                let place = value * last as f64;
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "it is from 0 to the last, and what is after the point is added below"
                )]
                let index = (place as usize).min(last - 1);
                let [low, high] = [index, index + 1]
                    .map(|index| f64::from(u16::from_be_bytes(entries[index])) / 65535.0);
                #[expect(clippy::cast_precision_loss, reason = "as above")]
                let after = place - index as f64;
                low + (high - low) * after
            }
            Self::Function(function) => function.light(value),
        }
    }

    /// Whether nobody would see a difference to this curve: one step of 8 bits, or of 16 in the dark, where powers are
    /// too steep for the numbers in a table.
    fn is_near(&self, curve: Curve) -> bool {
        (0..=u8::MAX).all(|value| {
            let value = f64::from(value) / 255.0;
            let light = self.light(value);
            #[expect(clippy::cast_possible_truncation, reason = "fewer digits will do")]
            let same = f64::from(curve.value(light as f32));
            (same - value).abs() < 1.0 / 255.0 || (light - curve.light(value)).abs() < 1.0 / 65535.0
        })
    }
}

/// The numbers that `data` starts with, which have 16 bits before the point and 16 after it (section 4.6).
fn fixed<const COUNT: usize>(data: &[u8]) -> Option<[f64; COUNT]> {
    let numbers = data.as_chunks::<4>().0.first_chunk::<COUNT>()?;
    Some(numbers.map(|number| f64::from(i32::from_be_bytes(number)) / 65536.0))
}
