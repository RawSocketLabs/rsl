//! Quantizers, which say how coarse the frequencies are.

/// The quantizer of a macroblock. With more than 8 bits, it can be below 0.
pub(crate) struct Quantizer {
    /// That of luma (`QPY`).
    pub(crate) luma: i8,

    /// How far below 0 that of luma can be (`QpBdOffsetY`).
    luma_below: i8,

    /// The same for color (`QpBdOffsetC`).
    color_below: i8,
}

impl Quantizer {
    /// `luma` is that of the slice. The others are how many bits samples have.
    pub(crate) fn new(luma: i8, luma_bits: u8, color_bits: u8) -> Self {
        Self {
            luma,
            luma_below: below(luma_bits),
            color_below: below(color_bits),
        }
    }

    /// The largest step to the next one (`mb_qp_delta`). To the other side, it can be 1 more.
    pub(crate) const fn most(&self) -> i8 {
        25 + self.luma_below / 2
    }

    /// Goes on to the next one (equation 7-37). At the end of the range, it starts over.
    pub(crate) fn change(&mut self, step: i8) {
        let count = 52 + i16::from(self.luma_below);
        let sum = i16::from(self.luma) + i16::from(step) + i16::from(self.luma_below);
        // It is at most 87.
        self.luma = sum.rem_euclid(count).to_le_bytes()[0].cast_signed() - self.luma_below;
    }

    /// That of luma, counted from 0 on (`QP'Y`).
    pub(crate) const fn luma(&self) -> u8 {
        (self.luma + self.luma_below).unsigned_abs()
    }

    /// That of a plane of color, counted from 0 on (`QP'C`). `offset` is that of the picture parameter set.
    pub(crate) fn color(&self, offset: i8) -> u8 {
        (color_quantizer(self.luma, offset, self.color_below) + self.color_below).unsigned_abs()
    }
}

/// How far below 0 quantizers can be if samples have so many bits, of which there are 8 to 14.
pub(crate) const fn below(bits: u8) -> i8 {
    6 * (bits - 8).cast_signed()
}

/// The quantizer of color (`QPC`) for one of luma from 30 on (table 8-15). Below, they are the same.
const COLOR: [i8; 22] = [
    29, 30, 31, 32, 32, 33, 34, 34, 35, 35, 36, 36, 37, 37, 37, 38, 38, 38, 39, 39, 39, 39,
];

/// The quantizer of color that goes with one of luma. It can be `below` 0.
pub(crate) fn color_quantizer(luma: i8, offset: i8, below: i8) -> i8 {
    let index = (luma + offset).clamp(-below, 51);
    match usize::try_from(index - 30) {
        Ok(place) => COLOR[place],
        Err(_) => index,
    }
}

#[cfg(test)]
mod tests {
    use super::{Quantizer, color_quantizer};

    #[test]
    fn steps_start_over_at_the_end_of_the_range() {
        let mut quantizer = Quantizer::new(51, 8, 8);
        quantizer.change(1);
        assert_eq!((quantizer.luma, quantizer.luma()), (0, 0));
        quantizer.change(-26);
        assert_eq!((quantizer.luma, quantizer.luma()), (26, 26));

        // With 10 bits, there are 12 more.
        let mut quantizer = Quantizer::new(51, 10, 10);
        quantizer.change(1);
        assert_eq!((quantizer.luma, quantizer.luma()), (-12, 0));
        quantizer.change(-1);
        assert_eq!((quantizer.luma, quantizer.luma()), (51, 63));

        let mut quantizer = Quantizer::new(51, 14, 14);
        assert_eq!(quantizer.most(), 43);
        quantizer.change(43);
        assert_eq!((quantizer.luma, quantizer.luma()), (6, 42));
    }

    #[test]
    fn color_is_finer_for_coarse_luma() {
        for (luma, offset, below, color) in [
            (29, 0, 0, 29),
            (30, 0, 0, 29),
            (51, 0, 0, 39),
            (51, 12, 0, 39),
            (40, -12, 0, 28),
            (3, -12, 0, 0),
            (3, -12, 12, -9),
            (-36, -12, 36, -36),
        ] {
            assert_eq!(
                color_quantizer(luma, offset, below),
                color,
                "{luma} {offset}"
            );
        }
        // Luma and color can have different numbers of bits.
        assert_eq!(Quantizer::new(-12, 10, 8).color(0), 0);
        assert_eq!(Quantizer::new(0, 8, 10).color(-3), 9);
    }
}
