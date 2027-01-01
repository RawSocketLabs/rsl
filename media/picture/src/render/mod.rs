//! Makes pictures to look at: smaller, upright and in red, green and blue.

pub(crate) mod curve;
pub(crate) mod matrix;
mod share;

use alloc::vec::Vec;

use crate::render::curve::{Curve, Lights};
use crate::render::matrix::{Matrix, Quick};
use crate::render::share::{Between, Share};
use crate::{Color, Edges, Error, Format, Frame, Layout, Picture, Range, Sample, Siting};

/// How to make a picture that is to be looked at.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Rendering {
    /// What is left out at the edges first, as the picture is stored. It may start or end anywhere, also between two
    /// samples that share one of color.
    pub hidden: Edges,

    /// Position of chroma samples in the source before cropping or rotation, when a
    /// container supplies it. [`Siting::Unspecified`] keeps the picture's [`Format::siting`].
    pub source_siting: Siting,

    /// How many samples a row has in the end, when the picture is turned.
    pub width: u32,

    /// How many rows there are in the end.
    pub height: u32,

    /// Whether left and right change places before the picture is turned.
    pub is_mirrored: bool,

    /// How it is turned.
    pub turn: Turn,

    /// How many bits a sample has: 1 to 16.
    pub bits: u8,

    /// Which red, green and blue its samples are ([`Color::primaries`]). Gray keeps to no such number.
    pub primaries: u8,

    /// How its samples stand for light ([`Color::transfer`]).
    ///
    /// 1, 6, 7 and 11 to 15 all have the curve of sRGB here, on both sides. The standards of video only say how cameras
    /// make values, and nearly all programs show these as they show images.
    pub transfer: u8,
}

/// How far a picture is turned clockwise.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Turn {
    /// Not at all.
    #[default]
    None,

    /// By 90°, so that the top is on the right.
    Quarter,

    /// By 180°.
    Half,

    /// By 270°, so that the top is on the left.
    ThreeQuarters,
}

impl Rendering {
    /// For screens and most programs: sRGB in 8 bits, not turned.
    #[must_use]
    pub const fn new(width: u32, height: u32) -> Self {
        Self {
            hidden: Edges {
                left: 0,
                right: 0,
                top: 0,
                bottom: 0,
            },
            source_siting: Siting::Unspecified,
            width,
            height,
            is_mirrored: false,
            turn: Turn::None,
            bits: 8,
            primaries: Color::SRGB.primaries,
            transfer: Color::SRGB.transfer,
        }
    }

    /// The size before the picture is turned.
    const fn size_before(&self) -> (u32, u32) {
        match self.turn {
            Turn::None | Turn::Half => (self.width, self.height),
            Turn::Quarter | Turn::ThreeQuarters => (self.height, self.width),
        }
    }

    /// How much of a picture of this format is left. `None` if that is nothing.
    fn rest_of(&self, format: &Format) -> Option<(u32, u32)> {
        let rest = |all: u32, before, after| {
            let rest = all.checked_sub(before)?.checked_sub(after)?;
            (rest > 0).then_some(rest)
        };
        let hidden = self.hidden;
        let width = rest(format.width, hidden.left, hidden.right)?;
        Some((width, rest(format.height, hidden.top, hidden.bottom)?))
    }

    /// Where a sample goes that is at `x` and `y` before the picture is mirrored and turned: in a row, and in which.
    const fn place(&self, x: usize, y: usize) -> (usize, usize) {
        let (width, height) = self.size_before();
        let (left, below) = (width as usize - 1 - x, height as usize - 1 - y);
        let (x, left) = if self.is_mirrored {
            (left, x)
        } else {
            (x, left)
        };
        match self.turn {
            Turn::None => (x, y),
            Turn::Quarter => (below, x),
            Turn::Half => (left, below),
            Turn::ThreeQuarters => (y, left),
        }
    }
}

impl Picture {
    /// This picture as red, green and blue, or gray if it is, in the size and the way that `to` says.
    ///
    /// `color` says what the samples mean, as a container may know better than the stream. What it doesn't say is
    /// taken from the [`Format`], and what that doesn't say either is taken to be the usual, see [`Color::completed`].
    ///
    /// Each new sample is the mean of all that it takes the place of, and it is the mean of their light, not of the
    /// values that stand for it. So a pattern of fine black and white lines gets as bright as it looks from afar.
    /// Colors that the new primaries can't make become the nearest value of each.
    ///
    /// # Errors
    ///
    /// If nothing is left of the picture without what is to be hidden, the new one would be empty, larger than that in
    /// any direction or of 0 or more than 16 bits, the colors of either are not known here, or there is not enough
    /// memory. Also if one of them is HDR (PQ or HLG), unless both are the same kind of it, as it isn't known here how to
    /// fit one into the other.
    pub fn rendered(&self, color: Color, to: &Rendering) -> Result<Self, Error> {
        Ok(self.with(Opacity::Whole, color, to)?.0)
    }

    /// The same for a picture that is transparent in places. It gives the new picture and how opaque that is.
    ///
    /// `alpha` is a [gray](Layout::Gray) picture of the same size, and 0 where nothing is to be seen. With any number of
    /// bits, the largest value is wholly opaque. What its format says of colors has no meaning.
    ///
    /// Each new sample is the mean light of what is to be seen of all that it takes the place of. So colors that are
    /// stored where nothing is to be seen don't get into the edges of what is. Where all of it is transparent, the new
    /// samples are 0. How opaque it is has [`Rendering::bits`], too.
    ///
    /// # Errors
    ///
    /// As for [`rendered`](Self::rendered), and if `alpha` is of another size or not gray.
    pub fn rendered_with_alpha(
        &self,
        alpha: &Self,
        color: Color,
        to: &Rendering,
    ) -> Result<(Self, Self), Error> {
        let (picture, Some(alpha)) = self.with(Opacity::Kept(alpha), color, to)? else {
            unreachable!("invariant: how opaque it is comes out if it is kept")
        };
        Ok((picture, alpha))
    }

    /// A picture that is transparent in places as it looks in front of white, for files that can't be transparent.
    ///
    /// `alpha` is the same as in [`rendered_with_alpha`](Self::rendered_with_alpha). Where half of the light gets through,
    /// half of that of white is added. Most programs mix the values that stand for light instead, which makes soft
    /// shadows darker than this.
    ///
    /// # Errors
    ///
    /// As for [`rendered_with_alpha`](Self::rendered_with_alpha), and if the picture is HDR, where white may be as bright
    /// as anything.
    pub fn rendered_on_white(
        &self,
        alpha: &Self,
        color: Color,
        to: &Rendering,
    ) -> Result<Self, Error> {
        Ok(self.with(Opacity::OnWhite(alpha), color, to)?.0)
    }

    /// The new picture, and how opaque it is if that was to be kept.
    fn with(
        &self,
        opacity: Opacity<'_>,
        color: Color,
        to: &Rendering,
    ) -> Result<(Self, Option<Self>), Error> {
        match self {
            Self::Eight(frame) => frame.rendered(opacity, color, to),
            Self::Sixteen(frame) => frame.rendered(opacity, color, to),
        }
    }
}

impl<S: Sample> Frame<S> {
    /// See [`Picture::with`].
    fn rendered(
        &self,
        opacity: Opacity<'_>,
        color: Color,
        to: &Rendering,
    ) -> Result<(Picture, Option<Picture>), Error> {
        let renderer = Renderer::new(self, opacity, color, to)?;
        if to.bits > 8 {
            let (frame, alpha) = renderer.run::<u16>()?;
            Ok((frame.into(), alpha.map(Picture::from)))
        } else {
            let (frame, alpha) = renderer.run::<u8>()?;
            Ok((frame.into(), alpha.map(Picture::from)))
        }
    }
}

/// How opaque a picture is, and what comes of that.
#[derive(Clone, Copy)]
enum Opacity<'a> {
    /// All of it is opaque.
    Whole,

    /// As this picture says, and the new one gets one, too.
    Kept(&'a Picture),

    /// As this picture says, and white is behind it.
    OnWhite(&'a Picture),
}

impl<'a> Opacity<'a> {
    /// What says it.
    const fn alpha(self) -> Option<&'a Picture> {
        match self {
            Self::Whole => None,
            Self::Kept(alpha) | Self::OnWhite(alpha) => Some(alpha),
        }
    }
}

/// The light of three colors, or only the first of them for gray, and how opaque it is, or how much of what is behind it
/// is to be seen if that is white. The light is only what is to be seen, so all four are simply added up. The last one
/// is not used if all is opaque.
type Lane = [f32; 4];

/// The same for a sum. A row can be so long that its parts are lost in fewer digits.
type Sum = [f64; 4];

/// Makes a picture out of a frame, one row after the other.
struct Renderer<'a, S> {
    frame: &'a Frame<S>,
    opacity: Opacity<'a>,
    to: &'a Rendering,

    /// How many samples of brightness are used of a row of the frame, and how many rows.
    size: (u32, u32),

    /// How large the new picture is before it is turned.
    small: (u32, u32),

    /// What is taken off the samples of each plane first.
    zeros: [f32; 3],

    /// What then makes red, green and blue of them, from 0 to 1.
    colors: Quick,

    /// What light these are.
    lights: Lights,

    /// What makes the new primaries of the old, if they are others.
    primaries: Option<Matrix>,

    /// Which values stand for that light.
    curve: Curve,
}

impl<'a, S: Sample> Renderer<'a, S> {
    fn new(
        frame: &'a Frame<S>,
        opacity: Opacity<'a>,
        color: Color,
        to: &'a Rendering,
    ) -> Result<Self, Error> {
        let format = frame.format();
        let color = color.or(format.color).completed(format);
        let small = to.size_before();
        if to.width == 0 || to.height == 0 {
            return Err(Error::Empty);
        }
        let size = to.rest_of(format).ok_or(Error::Empty)?;
        if small.0 > size.0 || small.1 > size.1 {
            return Err(Error::Larger);
        }
        let known = |number| Curve::new(number).ok_or(Error::Transfer(number));
        let (old, curve) = (known(color.transfer)?, known(to.transfer)?);
        if old != curve && (old.is_hdr() || curve.is_hdr()) {
            return Err(Error::Hdr);
        }
        if let Some(alpha) = opacity.alpha() {
            let alpha = alpha.format();
            let is_same_size = (alpha.width, alpha.height) == (format.width, format.height);
            if alpha.layout != Layout::Gray || !is_same_size {
                return Err(Error::Alpha);
            }
        }
        if matches!(opacity, Opacity::OnWhite(_)) && old.is_hdr() {
            return Err(Error::Hdr);
        }
        let primaries = if format.layout == Layout::Gray {
            None
        } else {
            // One of the two is not known if there is nothing between them.
            let unknown = if Matrix::between(color.primaries, 1).is_none() {
                color.primaries
            } else {
                to.primaries
            };
            let matrix = Matrix::between(color.primaries, to.primaries);
            let matrix = matrix.ok_or(Error::Primaries(unknown))?;
            (color.primaries != to.primaries).then_some(matrix)
        };
        let (zeros, colors) = Self::colors(format, color)?;
        Ok(Self {
            frame,
            opacity,
            to,
            size,
            small,
            zeros,
            colors,
            lights: Lights::new(old)?,
            primaries,
            curve,
        })
    }

    /// What makes red, green and blue from 0 to 1 of samples: first what to take off, and then how to mix them.
    fn colors(format: &Format, color: Color) -> Result<([f32; 3], Quick), Error> {
        // As equations 27 to 38 of H.273 do it.
        let bright = |plane| {
            let unit = libm::exp2f(f32::from(format.bits(plane)) - 8.0);
            if color.range == Range::Limited {
                (16.0 * unit, 219.0 * unit)
            } else {
                (0.0, 256.0 * unit - 1.0)
            }
        };
        let colored = |plane| {
            let unit = libm::exp2f(f32::from(format.bits(plane)) - 8.0);
            if color.range == Range::Limited {
                (128.0 * unit, 224.0 * unit)
            } else {
                (128.0 * unit, 256.0 * unit - 1.0)
            }
        };
        let is_mixed = !matches!(format.layout, Layout::Gray | Layout::Rgb) && color.matrix != 0;
        let of_plane = |plane| {
            if is_mixed && plane > 0 {
                colored(plane)
            } else {
                bright(plane)
            }
        };
        let matrix = match format.layout {
            Layout::Gray => Matrix([[1.0, 0.0, 0.0]; 3]),
            Layout::Rgb => Matrix([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
            // Red and blue can't be fewer than green.
            layout if color.matrix == 0 && layout.step(1) != (1, 1) => {
                return Err(Error::Matrix(0));
            }
            _ => Matrix::of_coefficients(color.matrix).ok_or(Error::Matrix(color.matrix))?,
        };
        let [first, second, third] = [0, 1, 2].map(of_plane);
        let factors = [first, second, third].map(|(_, most)| 1.0 / f64::from(most));
        Ok(([first.0, second.0, third.0], matrix.scaled(factors).into()))
    }

    /// Makes the new picture, and how opaque it is if that is kept.
    fn run<T: Sample>(&self) -> Result<(Frame<T>, Option<Frame<T>>), Error> {
        let old = self.frame.format();
        let layout = if old.layout == Layout::Gray {
            Layout::Gray
        } else {
            Layout::Rgb
        };
        let mut format = Format::new(self.to.width, self.to.height, layout, self.to.bits);
        format.color = Color {
            primaries: self.to.primaries,
            transfer: self.to.transfer,
            matrix: 0,
            range: Range::Full,
        };
        let mut frame = Frame::<T>::new(format, Edges::default(), u64::MAX)?;
        let mut alpha = match self.opacity {
            Opacity::Kept(_) => {
                let mut format =
                    Format::new(format.width, format.height, Layout::Gray, self.to.bits);
                format.color.range = Range::Full;
                Some(Frame::<T>::new(format, Edges::default(), u64::MAX)?)
            }
            Opacity::Whole | Opacity::OnWhite(_) => None,
        };

        let mut source = *old;
        if self.to.source_siting != Siting::Unspecified {
            source.siting = self.to.source_siting;
        }
        let columns = Columns::new(&source, self.to.hidden.left, self.size.0, self.small.0)?;
        let mut whole = room(self.size.0 as usize)?;
        // One more than there will be, as the last share of a row has none for it.
        let mut narrow = room(self.small.0 as usize + 1)?;
        let mut sums = room(self.small.0 as usize)?;
        for (y, share) in Share::all(self.size.1, self.small.1).enumerate() {
            self.read(self.to.hidden.top as usize + y, &columns, &mut whole);
            columns.narrow(&whole, &mut narrow);
            for (sum, light) in sums.iter_mut().zip(&narrow) {
                more(sum, light, share.first);
            }
            if share.is_last {
                self.write(share.to, &sums, &mut frame);
                if let Some(alpha) = &mut alpha {
                    self.put(share.to, &sums, alpha, 0, |sum| sum[3]);
                }
                sums.fill([0.0; 4]);
                for (sum, light) in sums.iter_mut().zip(&narrow) {
                    more(sum, light, share.second);
                }
            }
        }
        Ok((frame, alpha))
    }

    /// The light of each sample of a row, as much of it as is to be seen.
    fn read(&self, y: usize, columns: &Columns, row: &mut [Lane]) {
        let value = |sample: S| f32::from(sample.into());
        let samples = &self.frame.plane(0).row(y)[self.to.hidden.left as usize..];
        for (lane, &sample) in row.iter_mut().zip(samples) {
            lane[0] = value(sample);
        }
        let format = self.frame.format();
        for index in 1..format.layout.planes() {
            let plane = self.frame.plane(index);
            let (_, step) = format.layout.step(index);
            let between = Between::new(y, columns.halves_down, step as usize, plane.height());
            let (above, below) = (plane.row(between.first), plane.row(between.second));
            for (lane, column) in row.iter_mut().zip(&columns.colors) {
                let along = |row: &[S]| {
                    let (first, second) = (value(row[column.first]), value(row[column.second]));
                    first + (second - first) * column.far
                };
                let above = along(above);
                lane[index] = above + (along(below) - above) * between.far;
            }
        }
        let is_gray = format.layout == Layout::Gray;
        for lane in row.iter_mut() {
            let [a, b, c, _] = *lane;
            let samples = [a - self.zeros[0], b - self.zeros[1], c - self.zeros[2]];
            if is_gray {
                lane[0] = self.lights.light(self.colors.mix(samples)[0]);
            } else {
                let [red, green, blue] = self.colors.mix(samples);
                *lane = [
                    self.lights.light(red),
                    self.lights.light(green),
                    self.lights.light(blue),
                    0.0,
                ];
            }
        }
        match self.opacity.alpha() {
            Some(Picture::Eight(alpha)) => self.hide(alpha, y, row),
            Some(Picture::Sixteen(alpha)) => self.hide(alpha, y, row),
            None => {}
        }
    }

    /// Leaves only as much of the light of a row as is to be seen, and notes how much that is, or how much white is.
    fn hide<A: Sample>(&self, alpha: &Frame<A>, y: usize, row: &mut [Lane]) {
        let most = libm::exp2f(alpha.format().luma_bits.into()) - 1.0;
        let samples = &alpha.plane(0).row(y)[self.to.hidden.left as usize..];
        let is_on_white = matches!(self.opacity, Opacity::OnWhite(_));
        for (lane, &sample) in row.iter_mut().zip(samples) {
            let opaque = f32::from(sample.into()) / most;
            // Taken off here and not from the sum, whose rounding would leave a little white where all is opaque. Some
            // curves make that visible in what is black.
            let noted = if is_on_white { 1.0 - opaque } else { opaque };
            let [red, green, blue, _] = *lane;
            *lane = [red * opaque, green * opaque, blue * opaque, noted];
        }
    }

    /// Writes a new row. `y` is where it is before the picture is turned.
    fn write<T: Sample>(&self, y: usize, row: &[Sum], frame: &mut Frame<T>) {
        let lights = |sum: &Sum| {
            let lights = [sum[0], sum[1], sum[2]];
            let lights = self.primaries.map_or(lights, |matrix| matrix.mix(lights));
            let noted = sum[3];
            match self.opacity {
                Opacity::Whole => lights,
                Opacity::Kept(_) if noted > 0.0 => lights.map(|light| light / noted),
                Opacity::Kept(_) => [0.0; 3],
                // White is 1 of each.
                Opacity::OnWhite(_) => lights.map(|light| light + noted),
            }
        };
        for plane in 0..frame.format().layout.planes() {
            self.put(y, row, frame, plane, |sum| {
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "all of it is added up, so there are digits to spare"
                )]
                let light = lights(sum)[plane].clamp(0.0, 1.0) as f32;
                self.curve.value(light).into()
            });
        }
    }

    /// Writes a new row of one plane, with what `value` makes of each sum: 0 to 1.
    fn put<T: Sample>(
        &self,
        y: usize,
        row: &[Sum],
        frame: &mut Frame<T>,
        plane: usize,
        value: impl Fn(&Sum) -> f64,
    ) {
        let most = libm::exp2(self.to.bits.into()) - 1.0;
        let width = self.to.width as usize;
        let samples = frame.stored_mut(plane).into_samples();
        for (x, sum) in row.iter().enumerate() {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "it is from 0 to 65535"
            )]
            let sample = (value(sum).clamp(0.0, 1.0) * most + 0.5) as u16;
            let (x, y) = self.to.place(x, y);
            samples[y * width + x] = T::try_from(sample).unwrap_or_default();
        }
    }
}

/// What is the same for all rows.
struct Columns {
    /// Which samples of color each of brightness lies between. Empty if there is no color.
    colors: Vec<Between>,

    /// Which new samples each is part of.
    shares: Vec<Share>,

    /// How many half rows of brightness the first row of color is below the first.
    halves_down: usize,
}

impl Columns {
    /// For `old` samples from `left` on that become `new` ones.
    fn new(format: &Format, left: u32, old: u32, new: u32) -> Result<Self, Error> {
        let (step, step_down) = format.layout.step(1);
        // From the first sample of brightness to the last one that shares its color, there are twice as many halves. If
        // nothing is said, they are where most video has them.
        let [middle, middle_down] = [step, step_down].map(|step| step as usize - 1);
        let (halves, halves_down) = match format.siting {
            Siting::Unspecified | Siting::Left => (0, middle_down),
            Siting::Center => (middle, middle_down),
            Siting::TopLeft => (0, 0),
            Siting::Top => (middle, 0),
            Siting::BottomLeft => (0, 2 * middle_down),
            Siting::Bottom => (middle, 2 * middle_down),
        };
        let count = format.width.div_ceil(step) as usize;
        let mut colors = Vec::new();
        if format.layout.planes() > 1 {
            colors
                .try_reserve_exact(old as usize)
                .map_err(|_| Error::Memory)?;
            colors.extend(
                (left as usize..)
                    .take(old as usize)
                    .map(|index| Between::new(index, halves, step as usize, count)),
            );
        }
        let mut shares = Vec::new();
        shares
            .try_reserve_exact(old as usize)
            .map_err(|_| Error::Memory)?;
        shares.extend(Share::all(old, new));
        Ok(Self {
            colors,
            shares,
            halves_down,
        })
    }

    /// Makes a row narrower.
    fn narrow(&self, whole: &[Lane], narrow: &mut [Sum]) {
        narrow.fill([0.0; 4]);
        for (lane, share) in whole.iter().zip(&self.shares) {
            add(&mut narrow[share.to], lane, share.first);
            if share.is_last {
                add(&mut narrow[share.to + 1], lane, share.second);
            }
        }
    }
}

/// Adds a part of the light.
fn add(sum: &mut Sum, light: &Lane, part: f32) {
    for (sum, light) in sum.iter_mut().zip(light) {
        *sum += f64::from(light * part);
    }
}

/// Adds a part of what was added up.
fn more(sum: &mut Sum, light: &Sum, part: f32) {
    for (sum, light) in sum.iter_mut().zip(light) {
        *sum += light * f64::from(part);
    }
}

/// So many lanes without light.
fn room<T: Copy + Default>(count: usize) -> Result<Vec<[T; 4]>, Error> {
    let mut lanes = Vec::new();
    lanes.try_reserve_exact(count).map_err(|_| Error::Memory)?;
    lanes.resize(count, [T::default(); 4]);
    Ok(lanes)
}
