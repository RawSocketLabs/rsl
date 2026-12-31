//! Context-adaptive binary arithmetic decoding (sections 9.3.2 and 9.3.4.3).

use crate::Error;

/// One probability state. Each context adapts independently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Context {
    /// Probability index, from 0 to 62 for an adaptive context.
    state: u8,

    /// Most probable bin value.
    mps: bool,
}

impl Context {
    /// Equations 9-4 through 9-6. The right shift on a negative slope
    /// rounds down, including at low quantizers.
    pub(super) fn new(init: u8, qp: i8) -> Self {
        let slope = 5 * i16::from(init >> 4) - 45;
        let intercept = 8 * i16::from(init & 15) - 16;
        let pre = (((slope * i16::from(qp.clamp(0, 51))) >> 4) + intercept).clamp(1, 126);
        let mps = pre >= 64;
        let state = if mps { pre - 64 } else { 63 - pre };
        Self {
            state: state.to_le_bytes()[0],
            mps,
        }
    }
}

/// The decoder registers restart for each subset, even when probabilities
/// carry over from an earlier segment or a synchronized row.
pub(super) struct Arithmetic<'a> {
    /// Bytes not yet brought into the shift register.
    rest: &'a [u8],

    /// Most recently fetched bytes. Unread bits are at the low end.
    window: u64,

    /// Number of unread bits in the window.
    left: u32,

    /// Coding interval width after renormalization, from 256 to 510.
    range: u32,

    /// Coded value relative to the lower end of the interval.
    offset: u32,
}

impl<'a> Arithmetic<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Result<Self, Error> {
        let mut value = Self {
            rest: bytes,
            window: 0,
            left: 0,
            range: 0,
            offset: 0,
        };
        value.restart()?;
        Ok(value)
    }

    /// Initialize or restart immediately after PCM samples.
    pub(super) fn restart(&mut self) -> Result<(), Error> {
        self.range = 510;
        self.offset = self.read(9)?;
        if self.offset >= self.range {
            return Err(Error::Value("initial CABAC offset"));
        }
        Ok(())
    }

    /// Read up to sixteen raw bits, including uncompressed samples.
    #[inline]
    pub(super) fn read(&mut self, n: u32) -> Result<u32, Error> {
        debug_assert!(n <= 16);
        if self.left < n {
            self.refill(n)?;
        }
        self.left -= n;
        let [lo, hi, ..] = (self.window >> self.left).to_le_bytes();
        Ok(u32::from(u16::from_le_bytes([lo, hi])) & ((1 << n) - 1))
    }

    fn refill(&mut self, n: u32) -> Result<(), Error> {
        if let Some((word, tail)) = self.rest.split_first_chunk::<4>() {
            self.window = (self.window << 32) | u64::from(u32::from_be_bytes(*word));
            self.rest = tail;
            self.left += 32;
        } else {
            while self.left < n {
                let (&byte, tail) = self.rest.split_first().ok_or(Error::Short)?;
                self.rest = tail;
                self.window = (self.window << 8) | u64::from(byte);
                self.left += 8;
            }
        }
        Ok(())
    }

    /// Decode one context-coded binary decision and adapt its state.
    #[inline]
    pub(super) fn bin(&mut self, context: &mut Context) -> Result<bool, Error> {
        let state = usize::from(context.state);
        let low = u32::from(LPS[state][((self.range >> 6) & 3) as usize]);
        self.range -= low;
        let mps = context.mps;
        let less = self.offset >= self.range;
        if less {
            self.offset -= self.range;
            self.range = low;
            context.mps ^= state == 0;
            context.state = NEXT_LPS[state];
        } else {
            context.state = (context.state + 1).min(62);
        }
        self.normalize()?;
        Ok(mps ^ less)
    }

    #[inline]
    fn normalize(&mut self) -> Result<(), Error> {
        if self.range < 256 {
            let shift = 9 - self.range.bit_width();
            self.range <<= shift;
            self.offset = (self.offset << shift) | self.read(shift)?;
        }
        Ok(())
    }

    /// One equiprobable bin.
    #[inline]
    pub(super) fn bypass(&mut self) -> Result<bool, Error> {
        self.offset = (self.offset << 1) | self.read(1)?;
        let high = self.offset >= self.range;
        if high {
            self.offset -= self.range;
        }
        Ok(high)
    }

    /// Up to 32 consecutive bypass bins. The quotient yields their
    /// concatenation and the remainder is the new decoder offset.
    pub(super) fn bits(&mut self, mut count: u32) -> Result<u32, Error> {
        debug_assert!(count <= 32);
        let mut value = 0;
        while count > 0 {
            let n = count.min(16);
            let code = (self.offset << n) | self.read(n)?;
            value = (value << n) | (code / self.range);
            self.offset = code % self.range;
            count -= n;
        }
        Ok(value)
    }

    /// Range-extension alignment for coefficient signs and suffixes.
    pub(super) fn align_bypass(&mut self) -> Result<(), Error> {
        if self.offset >= 256 {
            return Err(Error::Value("aligned CABAC offset"));
        }
        self.range = 256;
        Ok(())
    }

    /// A true termination bin includes the alignment one bit. Consume
    /// padding up to the next byte boundary, ready for PCM or the end.
    pub(super) fn terminate(&mut self) -> Result<bool, Error> {
        self.range -= 2;
        if self.offset < self.range {
            self.normalize()?;
            return Ok(false);
        }
        if (self.window >> self.left) & 1 == 0 || self.read(self.left % 8)? != 0 {
            return Err(Error::Value("CABAC trailing bits"));
        }
        Ok(true)
    }

    /// After a terminating bin only the last subset can have zero words.
    pub(super) fn finish(&mut self, last: bool) -> Result<(), Error> {
        let count = self.left as usize / 8 + self.rest.len();
        if count == 0 {
            return Ok(());
        }
        if !last || !count.is_multiple_of(2) || self.rest.iter().any(|&b| b != 0) {
            return Err(Error::Value("CABAC trailing bytes"));
        }
        while self.left > 0 {
            if self.read(8)? != 0 {
                return Err(Error::Value("cabac_zero_word"));
            }
        }
        Ok(())
    }
}

/// Range for the less probable symbol, indexed by state and interval
/// bits 7 and 6 (table 9-52).
const LPS: [[u8; 4]; 64] = [
    [128, 176, 208, 240],
    [128, 167, 197, 227],
    [128, 158, 187, 216],
    [123, 150, 178, 205],
    [116, 142, 169, 195],
    [111, 135, 160, 185],
    [105, 128, 152, 175],
    [100, 122, 144, 166],
    [95, 116, 137, 158],
    [90, 110, 130, 150],
    [85, 104, 123, 142],
    [81, 99, 117, 135],
    [77, 94, 111, 128],
    [73, 89, 105, 122],
    [69, 85, 100, 116],
    [66, 80, 95, 110],
    [62, 76, 90, 104],
    [59, 72, 86, 99],
    [56, 69, 81, 94],
    [53, 65, 77, 89],
    [51, 62, 73, 85],
    [48, 59, 69, 80],
    [46, 56, 66, 76],
    [43, 53, 63, 72],
    [41, 50, 59, 69],
    [39, 48, 56, 65],
    [37, 45, 54, 62],
    [35, 43, 51, 59],
    [33, 41, 48, 56],
    [32, 39, 46, 53],
    [30, 37, 43, 50],
    [29, 35, 41, 48],
    [27, 33, 39, 45],
    [26, 31, 37, 43],
    [24, 30, 35, 41],
    [23, 28, 33, 39],
    [22, 27, 32, 37],
    [21, 26, 30, 35],
    [20, 24, 29, 33],
    [19, 23, 27, 31],
    [18, 22, 26, 30],
    [17, 21, 25, 28],
    [16, 20, 23, 27],
    [15, 19, 22, 25],
    [14, 18, 21, 24],
    [14, 17, 20, 23],
    [13, 16, 19, 22],
    [12, 15, 18, 21],
    [12, 14, 17, 20],
    [11, 14, 16, 19],
    [11, 13, 15, 18],
    [10, 12, 15, 17],
    [10, 12, 14, 16],
    [9, 11, 13, 15],
    [9, 11, 12, 14],
    [8, 10, 12, 14],
    [8, 9, 11, 13],
    [7, 9, 11, 12],
    [7, 9, 10, 12],
    [7, 8, 10, 11],
    [6, 8, 9, 11],
    [6, 7, 9, 10],
    [6, 7, 8, 9],
    [2, 2, 2, 2],
];

/// State transitions after the less probable symbol (table 9-53).
const NEXT_LPS: [u8; 64] = [
    0, 0, 1, 2, 2, 4, 4, 5, 6, 7, 8, 9, 9, 11, 11, 12, 13, 13, 15, 15, 16, 16, 18, 18, 19, 19, 21,
    21, 22, 22, 23, 24, 24, 25, 26, 26, 27, 27, 28, 29, 29, 30, 30, 30, 31, 32, 32, 33, 33, 33, 34,
    34, 35, 35, 35, 36, 36, 36, 37, 37, 37, 38, 38, 63,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_and_end_share_the_ninth_bit() {
        assert!(matches!(Arithmetic::new(&[255, 0]), Err(Error::Value(_))));
        assert!(matches!(Arithmetic::new(&[0]), Err(Error::Short)));
        let mut decoder = Arithmetic::new(&[254, 128, 0, 0]).unwrap();
        assert!(decoder.terminate().unwrap());
        assert!(decoder.finish(false).is_err());
        decoder.finish(true).unwrap();
        for bad in [[254, 0], [254, 129]] {
            assert!(Arithmetic::new(&bad).unwrap().terminate().is_err());
        }
    }

    #[test]
    fn grouped_bypass_decisions_match_single_bins_across_refills() {
        let bytes = [
            0x42, 0x91, 0, 2, 0x81, 0x98, 0x77, 0xc2, 0xa6, 0x54, 0x18, 0x22, 0x77,
        ];
        for width in 0..=32 {
            let mut one = Arithmetic::new(&bytes).unwrap();
            let mut many = Arithmetic::new(&bytes).unwrap();
            for _ in 0..2 {
                let mut value = 0_u32;
                for _ in 0..width {
                    value = (value << 1) | u32::from(one.bypass().unwrap());
                }
                assert_eq!(many.bits(width).unwrap(), value);
                assert_eq!(one.offset, many.offset);
            }
        }
    }

    #[test]
    fn the_least_certain_context_can_change_its_favored_value() {
        let mut state = Context::new(154, 26);
        assert_eq!((state.state, state.mps), (0, true));
        let mut decoder = Arithmetic::new(&[0xfa, 0xff, 0x90]).unwrap();
        assert!(!decoder.bin(&mut state).unwrap());
        assert_eq!((state.state, state.mps), (0, false));
        assert_eq!(decoder.range, 480);
    }
}
