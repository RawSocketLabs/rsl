//! What H.273 says that a picture is to look at, worked out the slow way and with more exact numbers.

use media_picture::{Color, Format, Layout, Range, Rendering, Siting};

/// Three numbers for each of three.
type Matrix = [[f64; 3]; 3];

/// A picture, and what is to be made of it.
pub(crate) struct Model<'a> {
    /// The rows of each plane that are shown.
    pub(crate) planes: &'a [Vec<Vec<u16>>],

    /// The same for how opaque it is, from 0 to 1. Without it, all of it is.
    pub(crate) alpha: Option<&'a [Vec<f64>]>,

    /// Whether white is behind it.
    pub(crate) is_on_white: bool,

    pub(crate) format: &'a Format,

    pub(crate) color: Color,

    pub(crate) to: &'a Rendering,
}

impl Model<'_> {
    /// All numbers of table 2 that mean something.
    pub(crate) const PRIMARIES: [u8; 11] = [1, 4, 5, 6, 7, 8, 9, 10, 11, 12, 22];

    /// How values stand for light. `transfer` is as in table 3, but those of cameras have the curve of sRGB.
    pub(crate) fn light(transfer: u8, value: f64) -> f64 {
        match transfer {
            4 => value.powf(2.2),
            5 => value.powf(2.8),
            8 => value,
            16 => {
                let root = value.powf(32.0 / 2523.0);
                let part = (root - 107.0 / 128.0).max(0.0);
                (part / (2413.0 / 128.0 - 2392.0 / 128.0 * root)).powf(8192.0 / 1305.0)
            }
            18 if value <= 0.5 => value * value / 3.0,
            18 => (((value - 0.559_910_73) / 0.178_832_77).exp() + 0.284_668_92) / 12.0,
            _ if value <= 0.040_45 => value / 12.92,
            _ => ((value + 0.055) / 1.055).powf(2.4),
        }
    }

    /// The other way around.
    pub(crate) fn value(transfer: u8, light: f64) -> f64 {
        match transfer {
            4 => light.powf(1.0 / 2.2),
            5 => light.powf(1.0 / 2.8),
            8 => light,
            16 => {
                let root = light.powf(1305.0 / 8192.0);
                let (above, below) = (107.0 + 2413.0 * root, 128.0 + 2392.0 * root);
                (above / below).powf(2523.0 / 32.0)
            }
            18 if light <= 1.0 / 12.0 => (3.0 * light).sqrt(),
            18 => 0.178_832_77 * (12.0 * light - 0.284_668_92).ln() + 0.559_910_73,
            _ if light <= 0.003_130_8 => light * 12.92,
            _ => 1.055 * light.powf(1.0 / 2.4) - 0.055,
        }
    }

    /// The light of a sample of the new picture before that is turned, and how opaque it is.
    pub(crate) fn light_of(&self, x: usize, y: usize) -> ([f64; 3], f64) {
        let (mut sums, mut seen, mut all) = ([0.0; 3], 0.0, 0.0);
        let hidden = self.to.hidden;
        let height = self.format.height - hidden.top - hidden.bottom;
        let width = self.format.width - hidden.left - hidden.right;
        for old_y in 0..height as usize {
            let down = Self::shared(old_y, y, height, self.to.height);
            for old_x in 0..width as usize {
                let part = down * Self::shared(old_x, x, width, self.to.width);
                if part > 0.0 {
                    let (x, y) = (hidden.left as usize + old_x, hidden.top as usize + old_y);
                    let light = self.light_at(x, y);
                    let opaque = part * self.alpha.map_or(1.0, |rows| rows[y][x]);
                    sums = [0, 1, 2].map(|index| sums[index] + opaque * light[index]);
                    seen += opaque;
                    all += part;
                }
            }
        }
        if seen == 0.0 {
            return ([f64::from(u8::from(self.is_on_white)); 3], 0.0);
        }
        let mean = sums.map(|sum| sum / seen);
        let light = if self.format.layout == Layout::Gray {
            mean
        } else {
            let [from, to] = [self.color.primaries, self.to.primaries].map(Self::to_eyes);
            // What reaches the eyes is the same part of white with both.
            Self::solve(&to, Self::mix(&from, mean))
        };
        let opaque = seen / all;
        let light = if self.is_on_white {
            light.map(|light| light * opaque + (1.0 - opaque))
        } else {
            light
        };
        (light.map(|light| light.clamp(0.0, 1.0)), opaque)
    }

    /// How much of an old sample lies in a new one.
    fn shared(old: usize, new: usize, old_size: u32, new_size: u32) -> f64 {
        let scale = f64::from(old_size) / f64::from(new_size);
        let start = Self::number(old).max(Self::number(new) * scale);
        let end = Self::number(old + 1).min(Self::number(new + 1) * scale);
        (end - start).max(0.0)
    }

    /// A place in a picture, or how many samples it has.
    fn number(count: usize) -> f64 {
        u32::try_from(count).expect("small").into()
    }

    /// The value of a plane at a place of brightness, between the samples around it.
    fn sample(&self, plane: usize, x: usize, y: usize) -> f64 {
        // In parts of the way from the first sample of brightness to the last one that shares its color.
        let offset = match self.format.siting {
            Siting::Unspecified | Siting::Left => (0.0, 0.5),
            Siting::Center => (0.5, 0.5),
            Siting::TopLeft => (0.0, 0.0),
            Siting::Top => (0.5, 0.0),
            Siting::BottomLeft => (0.0, 1.0),
            Siting::Bottom => (0.5, 1.0),
        };
        let (step, step_down) = self.format.layout.step(plane);
        let rows = &self.planes[plane];
        let across = offset.0 * f64::from(step - 1);
        let down = offset.1 * f64::from(step_down - 1);
        let (left, right, far) = Self::around(x, across, step, rows[0].len());
        let along = |row: &[u16]| f64::from(row[left]) * (1.0 - far) + f64::from(row[right]) * far;
        let (above, below, far) = Self::around(y, down, step_down, rows.len());
        along(&rows[above]) * (1.0 - far) + along(&rows[below]) * far
    }

    /// The two samples that a place of brightness lies between, and how far it is from the first.
    fn around(place: usize, offset: f64, step: u32, count: usize) -> (usize, usize, f64) {
        let last = Self::number(count - 1);
        let place = ((Self::number(place) - offset) / f64::from(step)).clamp(0.0, last);
        let first = (0..count)
            .rev()
            .find(|&index| Self::number(index) <= place)
            .expect("0 is");
        (
            first,
            (first + 1).min(count - 1),
            place - Self::number(first),
        )
    }

    /// The light of red, green and blue at a place of the old picture.
    fn light_at(&self, x: usize, y: usize) -> [f64; 3] {
        let is_limited = self.color.range == Range::Limited;
        let sample = |plane| {
            let bits = i32::from(self.format.bits(plane));
            (
                self.sample(plane, x, y),
                2_f64.powi(bits - 8),
                2_f64.powi(bits) - 1.0,
            )
        };
        let bright = |plane| {
            let (sample, unit, most) = sample(plane);
            if is_limited {
                (sample / unit - 16.0) / 219.0
            } else {
                sample / most
            }
        };
        let colored = |plane| {
            let (sample, unit, most) = sample(plane);
            if is_limited {
                (sample / unit - 128.0) / 224.0
            } else {
                (sample - 128.0 * unit) / most
            }
        };
        let values = match self.format.layout {
            Layout::Gray => [bright(0); 3],
            Layout::Rgb => [bright(0), bright(1), bright(2)],
            _ => {
                let (of_red, of_blue) = match self.color.matrix {
                    1 => (0.2126, 0.0722),
                    4 => (0.30, 0.11),
                    7 => (0.212, 0.087),
                    9 => (0.2627, 0.0593),
                    _ => (0.299, 0.114),
                };
                // Equations 45 to 47, solved for red, blue and green.
                let (bright, blue, red) = (bright(0), colored(1), colored(2));
                let red = bright + 2.0 * (1.0 - of_red) * red;
                let blue = bright + 2.0 * (1.0 - of_blue) * blue;
                let green = (bright - of_red * red - of_blue * blue) / (1.0 - of_red - of_blue);
                [red, green, blue]
            }
        };
        values.map(|value| Self::light(self.color.transfer, value.clamp(0.0, 1.0)))
    }

    /// Table 2, in its order: x and y of green, blue, red and white.
    const fn points(primaries: u8) -> [[f64; 2]; 4] {
        const D65: [f64; 2] = [0.3127, 0.3290];
        const C: [f64; 2] = [0.310, 0.316];

        match primaries {
            1 => [[0.300, 0.600], [0.150, 0.060], [0.640, 0.330], D65],
            4 => [[0.21, 0.71], [0.14, 0.08], [0.67, 0.33], C],
            5 => [[0.29, 0.60], [0.15, 0.06], [0.64, 0.33], D65],
            6 | 7 => [[0.310, 0.595], [0.155, 0.070], [0.630, 0.340], D65],
            8 => [[0.243, 0.692], [0.145, 0.049], [0.681, 0.319], C],
            9 => [[0.170, 0.797], [0.131, 0.046], [0.708, 0.292], D65],
            10 => [[0.0, 1.0], [0.0, 0.0], [1.0, 0.0], [1.0 / 3.0, 1.0 / 3.0]],
            11 => [
                [0.265, 0.690],
                [0.150, 0.060],
                [0.680, 0.320],
                [0.314, 0.351],
            ],
            12 => [[0.265, 0.690], [0.150, 0.060], [0.680, 0.320], D65],
            22 => [[0.295, 0.605], [0.155, 0.077], [0.630, 0.340], D65],
            _ => panic!("it means nothing"),
        }
    }

    /// What makes of the light of red, green and blue what the three kinds of cells in the eye get, by Bradford. White is
    /// 1 for each of them.
    fn to_eyes(primaries: u8) -> Matrix {
        let cells = [
            [0.8951, 0.2664, -0.1614],
            [-0.7502, 1.7135, 0.0367],
            [0.0389, -0.0685, 1.0296],
        ];
        let seen = |[x, y]: [f64; 2]| Self::mix(&cells, [x / y, 1.0, (1.0 - x - y) / y]);
        let [green, blue, red, white] = Self::points(primaries);
        // Blue can have no brightness at all, so it is not divided by that.
        let color = |[x, y]: [f64; 2]| Self::mix(&cells, [x, y, 1.0 - x - y]);
        let (red, green, blue, white) = (color(red), color(green), color(blue), seen(white));
        let colors = [0, 1, 2].map(|cell| [red[cell], green[cell], blue[cell]]);
        let amounts = Self::solve(&colors, white);
        [0, 1, 2]
            .map(|cell| [0, 1, 2].map(|color| colors[cell][color] * amounts[color] / white[cell]))
    }

    fn mix(matrix: &Matrix, [a, b, c]: [f64; 3]) -> [f64; 3] {
        matrix.map(|[x, y, z]| x * a + y * b + z * c)
    }

    /// What `matrix` makes `mixed` of, by Cramer's rule.
    fn solve(matrix: &Matrix, mixed: [f64; 3]) -> [f64; 3] {
        let size = |m: &Matrix| {
            m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
                - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
                + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
        };
        let all = size(matrix);
        [0, 1, 2].map(|column| {
            let mut other = *matrix;
            for (row, value) in other.iter_mut().zip(mixed) {
                row[column] = value;
            }
            size(&other) / all
        })
    }
}
