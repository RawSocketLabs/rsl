//! Mixes three values, as between the ways to write a color.

/// What each of three new values takes of each of three others, row by row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Matrix(pub(crate) [[f64; 3]; 3]);

/// The same with fewer digits, for what is done with every sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Quick([[f32; 3]; 3]);

impl Quick {
    /// The mix of these values.
    pub(crate) fn mix(&self, [a, b, c]: [f32; 3]) -> [f32; 3] {
        self.0.map(|[x, y, z]| x * a + y * b + z * c)
    }
}

impl From<Matrix> for Quick {
    #[expect(clippy::cast_possible_truncation, reason = "fewer digits will do")]
    fn from(matrix: Matrix) -> Self {
        Self(matrix.0.map(|row| row.map(|value| value as f32)))
    }
}

impl Matrix {
    /// For eyes that are used to one white and then to another, by Bradford.
    const EYES: Self = Self([
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ]);

    /// The mix of these values.
    pub(crate) fn mix(&self, [a, b, c]: [f64; 3]) -> [f64; 3] {
        self.0.map(|[x, y, z]| x * a + y * b + z * c)
    }

    /// First mixes by `first`, and then by this.
    pub(crate) fn after(&self, first: &Self) -> Self {
        let columns = first.turned().0.map(|column| self.mix(column));
        Self(columns).turned()
    }

    /// This, but each of the values is multiplied with one of `factors` before.
    pub(crate) fn scaled(&self, factors: [f64; 3]) -> Self {
        Self(self.0.map(|[x, y, z]| {
            let [a, b, c] = factors;
            [x * a, y * b, z * c]
        }))
    }

    /// What undoes it. Its rows may not lie in one plane.
    pub(crate) fn inverse(&self) -> Self {
        let [a, b, c] = self.0;
        let cross = |[a, b, c]: [f64; 3], [x, y, z]: [f64; 3]| {
            [b * z - c * y, c * x - a * z, a * y - b * x]
        };
        let columns = [cross(b, c), cross(c, a), cross(a, b)];
        let size = a
            .iter()
            .zip(&columns[0])
            .map(|(&a, &column)| a * column)
            .sum::<f64>();
        Self(columns.map(|column| column.map(|value| value / size))).turned()
    }

    /// Rows for columns.
    pub(crate) fn turned(&self) -> Self {
        Self([0, 1, 2].map(|column| self.0.map(|row| row[column])))
    }

    /// Turns the light of three primaries into X, Y and Z (`ColourPrimaries`, table 2 of H.273), and says how much of
    /// these white has.
    fn of_primaries(number: u8) -> Option<(Self, [f64; 3])> {
        const DAYLIGHT: (f64, f64) = (0.3127, 0.3290);

        // Red, green, blue and white.
        let (red, green, blue, white) = match number {
            1 => ((0.64, 0.33), (0.30, 0.60), (0.15, 0.06), DAYLIGHT),
            4 => ((0.67, 0.33), (0.21, 0.71), (0.14, 0.08), (0.310, 0.316)),
            5 => ((0.64, 0.33), (0.29, 0.60), (0.15, 0.06), DAYLIGHT),
            6 | 7 => ((0.630, 0.340), (0.310, 0.595), (0.155, 0.070), DAYLIGHT),
            8 => (
                (0.681, 0.319),
                (0.243, 0.692),
                (0.145, 0.049),
                (0.310, 0.316),
            ),
            9 => ((0.708, 0.292), (0.170, 0.797), (0.131, 0.046), DAYLIGHT),
            10 => ((1.0, 0.0), (0.0, 1.0), (0.0, 0.0), (1.0 / 3.0, 1.0 / 3.0)),
            11 => (
                (0.680, 0.320),
                (0.265, 0.690),
                (0.150, 0.060),
                (0.314, 0.351),
            ),
            12 => ((0.680, 0.320), (0.265, 0.690), (0.150, 0.060), DAYLIGHT),
            22 => ((0.630, 0.340), (0.295, 0.605), (0.155, 0.077), DAYLIGHT),
            _ => return None,
        };
        let whole = |(x, y): (f64, f64)| [x, y, 1.0 - x - y];
        let colors = Self([whole(red), whole(green), whole(blue)]).turned();
        let white = whole(white).map(|value| value / white.1);
        Some((colors.scaled(colors.inverse().mix(white)), white))
    }

    /// Turns the light of three primaries into X, Y and Z for eyes that are used to `white`.
    pub(crate) fn of_primaries_under(number: u8, white: [f64; 3]) -> Option<Self> {
        let (matrix, own) = Self::of_primaries(number)?;
        let (before, after) = (Self::EYES.mix(own), Self::EYES.mix(white));
        let factors = [
            after[0] / before[0],
            after[1] / before[1],
            after[2] / before[2],
        ];
        let adapted = Self::EYES.inverse().scaled(factors).after(&Self::EYES);
        Some(adapted.after(&matrix))
    }

    /// Turns the light of three primaries into that of others. White stays white.
    pub(crate) fn between(from: u8, to: u8) -> Option<Self> {
        let (to, white) = Self::of_primaries(to)?;
        Some(to.inverse().after(&Self::of_primaries_under(from, white)?))
    }

    /// Turns brightness and two colors into red, green and blue (`MatrixCoefficients`, table 4 of H.273). The first is
    /// from 0 to 1, and the others from -0.5 to 0.5.
    pub(crate) fn of_coefficients(number: u8) -> Option<Self> {
        let (red, blue) = match number {
            // Green, blue and red.
            0 => return Some(Self([[0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]])),
            1 => (0.2126, 0.0722),
            4 => (0.30, 0.11),
            5 | 6 => (0.299, 0.114),
            7 => (0.212, 0.087),
            9 => (0.2627, 0.0593),
            _ => return None,
        };
        let green = 1.0 - red - blue;
        let (more_red, more_blue) = (2.0 * (1.0 - red), 2.0 * (1.0 - blue));
        Some(Self([
            [1.0, 0.0, more_red],
            [1.0, -more_blue * blue / green, -more_red * red / green],
            [1.0, more_blue, 0.0],
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::Matrix;

    /// Whether they are nearly the same.
    fn assert_near(ours: [f64; 3], expected: [f64; 3]) {
        for (our, expected) in ours.into_iter().zip(expected) {
            assert!((our - expected).abs() < 2e-4, "{ours:?} is not {expected}");
        }
    }

    #[test]
    fn primaries_give_the_known_mixes() {
        // The usual numbers from sRGB to X, Y and Z (IEC 61966-2-1), and from BT.2020 to BT.709 (BT.2087).
        let (matrix, _) = Matrix::of_primaries(1).expect("known");
        assert_near(matrix.0[0], [0.4124, 0.3576, 0.1805]);
        assert_near(matrix.0[1], [0.2126, 0.7152, 0.0722]);
        assert_near(matrix.0[2], [0.0193, 0.1192, 0.9505]);
        let matrix = Matrix::between(9, 1).expect("known");
        assert_near(matrix.0[0], [1.6605, -0.5876, -0.0728]);
        assert_near(matrix.0[1], [-0.1246, 1.1329, -0.0083]);
        assert_near(matrix.0[2], [-0.0182, -0.1006, 1.1187]);
    }

    #[test]
    fn white_stays_white_between_all_primaries() {
        let known = [1, 4, 5, 6, 7, 8, 9, 10, 11, 12, 22];
        for from in 0..=u8::MAX {
            for to in 0..=u8::MAX {
                let matrix = Matrix::between(from, to);
                assert_eq!(
                    matrix.is_some(),
                    known.contains(&from) && known.contains(&to)
                );
                if let Some(matrix) = matrix {
                    assert_near(matrix.mix([1.0; 3]), [1.0; 3]);
                    let back = Matrix::between(to, from).expect("known");
                    assert_near(back.mix(matrix.mix([0.2, 0.5, 0.7])), [0.2, 0.5, 0.7]);
                }
            }
        }
    }

    #[test]
    fn coefficients_give_back_what_was_mixed() {
        // The share of red and blue in brightness (table 4), and equations 45 to 47.
        for (number, red, blue) in [
            (1, 0.2126, 0.0722),
            (4, 0.30, 0.11),
            (5, 0.299, 0.114),
            (6, 0.299, 0.114),
            (7, 0.212, 0.087),
            (9, 0.2627, 0.0593),
        ] {
            let colors @ [r, g, b] = [0.9_f64, 0.3, 0.1];
            let bright = red * r + (1.0 - red - blue) * g + blue * b;
            let (blue, red) = (
                0.5 * (b - bright) / (1.0 - blue),
                0.5 * (r - bright) / (1.0 - red),
            );
            let matrix = Matrix::of_coefficients(number).expect("known");
            assert_near(matrix.mix([bright, blue, red]), colors);
        }
        let matrix = Matrix::of_coefficients(0).expect("known");
        assert_near(matrix.mix([0.2, 0.3, 0.4]), [0.4, 0.2, 0.3]);
        let known = (0..=u8::MAX).filter(|&number| Matrix::of_coefficients(number).is_some());
        assert!(known.eq([0, 1, 4, 5, 6, 7, 9]));
    }
}
