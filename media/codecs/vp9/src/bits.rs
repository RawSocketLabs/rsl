//! Fixed-width numbers in the uncompressed header (sections 4.9 and 9.1).

use crate::Error;

/// A forward reader. Only a partial byte is carried between fields, regardless of frame length.
pub(crate) struct Bits<'a> {
    /// The bytes not yet fetched.
    rest: &'a [u8],

    /// Recently fetched bytes, newest in the low bits.
    word: u32,

    /// Number of low bits of the word still unread.
    left: u8,
}

impl<'a> Bits<'a> {
    pub(crate) const fn new(rest: &'a [u8]) -> Self {
        Self {
            rest,
            word: 0,
            left: 0,
        }
    }

    /// Up to sixteen bits, most significant first.
    fn take(&mut self, count: u8) -> Result<u32, Error> {
        debug_assert!(count <= 16);
        while self.left < count {
            let (&byte, rest) = self.rest.split_first().ok_or(Error::Short)?;
            self.rest = rest;
            self.word = self.word << 8 | u32::from(byte);
            self.left += 8;
        }
        self.left -= count;
        Ok((self.word >> self.left) & ((1 << count) - 1))
    }

    pub(crate) fn flag(&mut self) -> Result<bool, Error> {
        Ok(self.take(1)? != 0)
    }

    pub(crate) fn byte(&mut self, count: u8) -> Result<u8, Error> {
        debug_assert!(count <= 8);
        Ok(self.take(count)?.to_le_bytes()[0])
    }

    pub(crate) fn short(&mut self) -> Result<u32, Error> {
        self.take(16)
    }

    /// Frame marker and profile, through the extra reserved bit in profile 3.
    pub(crate) fn profile(&mut self) -> Result<u8, Error> {
        if self.byte(2)? != 2 {
            return Err(Error::Value("frame_marker"));
        }
        let profile = self.byte(1)? + 2 * self.byte(1)?;
        if profile == 3 {
            self.zero()?;
        }
        Ok(profile)
    }

    /// For a prefix probe, stop at the sync code or rule out a keyframe.
    pub(crate) fn key_profile(&mut self) -> Result<Option<u8>, Error> {
        let profile = self.profile()?;

        // show_existing_frame or a nonzero frame_type.
        if self.flag()? || self.flag()? {
            return Ok(None);
        }

        // show_frame and error_resilient_mode do not affect the picture description.
        self.byte(2)?;
        Ok(Some(profile))
    }

    /// The magnitude comes first. Even a zero has a sign bit.
    pub(crate) fn signed(&mut self, count: u8) -> Result<i8, Error> {
        debug_assert!(count <= 7);
        let value = self.byte(count)?.cast_signed();
        Ok(if self.flag()? { -value } else { value })
    }

    pub(crate) fn zero(&mut self) -> Result<(), Error> {
        if self.flag()? {
            return Err(Error::Value("reserved_zero"));
        }
        Ok(())
    }

    /// Checks the zero bits up to the byte boundary and gives the following bytes.
    pub(crate) fn aligned(self) -> Result<&'a [u8], Error> {
        if self.word & ((1 << self.left) - 1) != 0 {
            return Err(Error::Value("trailing bits"));
        }
        Ok(self.rest)
    }
}
