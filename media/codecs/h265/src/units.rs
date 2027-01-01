//! Delimiting units by their stored lengths or by start codes.

use core::iter::FusedIterator;

use crate::{Error, Unit};

/// Width of the big-endian length before each unit in a packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SizeLen {
    /// One byte.
    One = 1,

    /// Two bytes, also used inside each array of a [`Setup`](crate::Setup).
    Two,

    /// Three bytes. Reserved in the file format, but still unambiguous.
    Three,

    /// Four bytes.
    Four,
}

/// Units in a packet or byte stream, in decoding order.
///
/// If a header is bad, the next call still gives the following unit. If a
/// size runs past the end or the stream loses its framing, the error is final.
#[derive(Clone, Debug)]
pub struct Units<'a> {
    /// Bytes still to read, including the next length or start code.
    rest: &'a [u8],

    /// Absent in a byte stream.
    size_len: Option<SizeLen>,
}

impl<'a> Units<'a> {
    /// A packet from MP4 or Matroska. The [`Setup`](crate::Setup) of the
    /// track says how many bytes each length takes.
    #[must_use]
    pub const fn sized(packet: &'a [u8], size_len: SizeLen) -> Self {
        Self {
            rest: packet,
            size_len: Some(size_len),
        }
    }

    /// An Annex B byte stream. Accepts both three- and four-byte start codes,
    /// without checking which units require a fourth byte. Leading and trailing
    /// zeros are skipped. A stream of only zeros has no units.
    ///
    /// # Errors
    ///
    /// If the stream has other data before its first start code.
    pub fn after_start_codes(stream: &'a [u8]) -> Result<Self, Error> {
        let zeros = leading_zeros(stream);
        let rest = match stream.get(zeros) {
            None => &[][..],
            Some(1) if zeros >= 2 => &stream[zeros - 2..],
            Some(_) => return Err(Error::NoStart),
        };
        Ok(Self {
            rest,
            size_len: None,
        })
    }

    /// Consume one length and exactly that many bytes. A zero length still
    /// advances the cursor and lets the header reader report the empty unit.
    fn sized_bytes(&mut self, width: SizeLen) -> Result<&'a [u8], Error> {
        let (size, rest) = self
            .rest
            .split_at_checked(width as usize)
            .ok_or(Error::Short)?;
        let size = size
            .iter()
            .fold(0_u32, |n, &byte| (n << 8) | u32::from(byte));
        let size = usize::try_from(size).map_err(|_| Error::Short)?;
        let (bytes, rest) = rest.split_at_checked(size).ok_or(Error::Short)?;
        self.rest = rest;
        Ok(bytes)
    }

    /// Section B.3 ends a unit at 00 00 00 or 00 00 01. Check the next
    /// prefix on the following call, so a bad separator cannot hide a good unit.
    fn delimited_bytes(&mut self) -> Result<&'a [u8], Error> {
        let zeros = leading_zeros(self.rest);
        let Some((&1, body)) = self.rest[zeros..].split_first() else {
            return Err(Error::NoStart);
        };
        let mut at = 2;
        while let Some(&byte) = body.get(at) {
            if byte > 1 {
                // No three-byte boundary can include this byte.
                at += 3;
            } else if body[at - 2..at] == [0, 0] {
                let (bytes, next) = body.split_at(at - 2);
                self.rest = if next.iter().all(|&b| b == 0) {
                    &[]
                } else {
                    next
                };
                return Ok(bytes);
            } else {
                at += 1;
            }
        }
        self.rest = &[];

        // One or two trailing zeros before EOF do not form a boundary.
        let end = body
            .iter()
            .rposition(|&byte| byte != 0)
            .map_or(0, |i| i + 1);
        Ok(&body[..end])
    }
}

fn leading_zeros(bytes: &[u8]) -> usize {
    bytes.iter().take_while(|&&byte| byte == 0).count()
}

impl<'a> Iterator for Units<'a> {
    type Item = Result<Unit<'a>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let bytes = match self.size_len {
            Some(width) => self.sized_bytes(width),
            None => self.delimited_bytes(),
        };
        if bytes.is_err() {
            self.rest = &[];
        }
        Some(bytes.and_then(Unit::new))
    }
}

impl FusedIterator for Units<'_> {}
