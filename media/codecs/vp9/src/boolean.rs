//! VP9 binary arithmetic decoder (section 9.2). Each header and tile starts a new one.

use crate::Error;

/// One partition with the coded value in the most significant byte. Unlike a raw bit
/// reader this may consume zero to seven bits per decision.
pub(crate) struct Boolean<'a> {
    /// Bytes still to put into the window.
    rest: &'a [u8],

    /// Current interval width from 128 to 255 before each decision.
    range: u32,

    /// Eight bits of value followed by up to 22 bits of input and zeros.
    window: u32,

    /// Number of unread bits in the window, excluding the value.
    left: u32,
}

impl<'a> Boolean<'a> {
    /// The first decision, with equal probabilities, must be zero.
    pub(crate) fn new(data: &'a [u8]) -> Result<Self, Error> {
        let (&first, rest) = data.split_first().ok_or(Error::Short)?;
        if first >= 128 {
            return Err(Error::Value("marker"));
        }
        Ok(Self {
            rest,
            range: 128,
            window: u32::from(first) << 24,
            left: 0,
        })
    }

    /// Decode one decision with probability `p / 256` of zero.
    #[inline]
    pub(crate) fn read(&mut self, p: u8) -> Result<bool, Error> {
        let split = 1 + (((self.range - 1) * u32::from(p)) >> 8);
        let bit = self.window >= split << 24;
        if bit {
            self.window -= split << 24;
            self.range -= split;
        } else {
            self.range = split;
        }
        let shift = self.range.leading_zeros() - 24;
        if self.left < shift {
            self.refill()?;
        }
        self.left -= shift;
        self.range <<= shift;
        self.window <<= shift;
        Ok(bit)
    }

    /// There are at most six unread bits here. Two new bytes always fit.
    #[inline]
    fn refill(&mut self) -> Result<(), Error> {
        match self.rest {
            [a, b, rest @ ..] => {
                self.window |= u32::from(u16::from_be_bytes([*a, *b])) << (8 - self.left);
                self.left += 16;
                self.rest = rest;
            }
            [last] => {
                self.window |= u32::from(*last) << (16 - self.left);
                self.left += 8;
                self.rest = &[];
            }
            [] => return Err(Error::Short),
        }
        Ok(())
    }

    #[inline]
    pub(crate) fn bit(&mut self) -> Result<bool, Error> {
        self.read(128)
    }

    /// Up to eight equally likely bits, most significant first.
    pub(crate) fn literal(&mut self, width: u8) -> Result<u8, Error> {
        debug_assert!(width <= 8);
        let mut value = 0;
        for _ in 0..width {
            value = value << 1 | u8::from(self.bit()?);
        }
        Ok(value)
    }

    /// Unconsumed bits, including those prefetched into the window, must be zero.
    pub(crate) fn finish(self) -> Result<(), Error> {
        if self.window << 8 != 0 || self.rest.iter().any(|&b| b != 0) {
            Err(Error::Value("padding"))
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn the_marker_and_padding_belong_to_each_partition() {
        assert!(matches!(Boolean::new(&[]), Err(Error::Short)));
        assert!(matches!(Boolean::new(&[128]), Err(Error::Value("marker"))));
        assert_eq!(Boolean::new(&[127]).unwrap().finish(), Ok(()));
        assert_eq!(Boolean::new(&[0]).unwrap().bit(), Err(Error::Short));
        let mut b = Boolean::new(&[42, 128, 0, 0]).unwrap();
        assert_eq!(b.bit(), Ok(false));
        assert_eq!(b.finish(), Ok(()));
        for data in [&[42, 64, 0, 0], &[42, 0, 1, 0], &[42, 0, 0, 1]] {
            let mut b = Boolean::new(data).unwrap();
            assert_eq!(b.bit(), Ok(false));
            assert_eq!(b.finish(), Err(Error::Value("padding")));
        }
    }

    proptest! {
        /// Section 9.2.2, shifting in one bit at a time, with no prefetching.
        #[test]
        fn decisions_and_exhaustion_agree_with_single_bit_reads(
            first in 0_u8..128,
            tail in prop::collection::vec(any::<u8>(), 0..32),
            probabilities in prop::collection::vec(any::<u8>(), 0..300)
        ) {
            let mut data = std::vec![first];
            data.extend_from_slice(&tail);
            let mut b = Boolean::new(&data).unwrap();
            let mut range = 128_u16;
            let mut value = u16::from(first);
            let mut bits = tail.iter().flat_map(|byte| (0..8).rev().map(move |n| byte >> n & 1));
            for p in probabilities {
                let split = 1 + (((range - 1) * u16::from(p)) >> 8);
                let bit = value >= split;
                if bit {
                    range -= split;
                    value -= split;
                } else {
                    range = split;
                }
                while range < 128 {
                    let Some(next) = bits.next() else {
                        prop_assert_eq!(b.read(p), Err(Error::Short));
                        return Ok(());
                    };
                    value = 2 * value + u16::from(next);
                    range *= 2;
                }
                prop_assert_eq!(b.read(p), Ok(bit));
            }
            prop_assert_eq!(b.finish().is_ok(), bits.all(|bit| bit == 0));
        }
    }
}
