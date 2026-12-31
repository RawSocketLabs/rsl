//! Units, which a stream is made of.

use alloc::borrow::Cow;
use alloc::vec::Vec;
use core::iter::FusedIterator;
use core::ops::BitAnd;

use crate::Error;
use crate::bits::Bits;

/// A part of a stream that can be read by itself (a NAL unit, section 7.3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Unit<'a> {
    /// What it has.
    pub kind: Kind,

    /// How much others depend on it, from 0 to 3 (`nal_ref_idc`). If it is 0 for the slices of a picture, no other
    /// picture needs that one.
    pub importance: u8,

    /// All of its bytes, as they are stored.
    pub bytes: &'a [u8],
}

/// Message framing and identifiers from one supplemental enhancement
/// information (SEI) unit. All message bytes remain in [`Unit::bytes`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Sei {
    /// Number of messages in this unit.
    pub messages: usize,

    /// The sequence parameter set named by a buffering period
    /// (`seq_parameter_set_id`). Must agree with the primary picture.
    pub buffering_period: Option<u8>,

    /// The UUID if the only message is unregistered user data (`uuid_iso_iec_11578`).
    pub unregistered: Option<[u8; 16]>,

    /// Whether any message signals a recovery point.
    pub recovery_point: bool,
}

/// What a unit has (`nal_unit_type`, table 7-1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Kind {
    /// 1: a slice of a picture that is not an IDR picture.
    Slice,

    /// 2 to 4: a part of a slice that is split over several units.
    Partition,

    /// 5: a slice of an IDR picture, at which decoding can start.
    IdrSlice,

    /// 6: supplemental enhancement information, which a decoder can do without.
    Information,

    /// 7: a [`SequenceSet`](crate::SequenceSet).
    SequenceSet,

    /// 8: a [`PictureSet`](crate::PictureSet).
    PictureSet,

    /// 9: comes before all others of a picture, if it is there.
    Delimiter,

    /// 10: the next picture is an IDR picture.
    EndOfSequence,

    /// 11: nothing follows.
    EndOfStream,

    /// 12: bytes that mean nothing.
    Filler,

    /// Anything else, with its number. This standard says that decoders skip some, and others belong to its
    /// extensions, for pictures of a second eye or in several sizes, or for transparency.
    Other(u8),
}

/// Takes a packet or a stream apart into its units.
///
/// A unit that is empty or doesn't start as one should is an error, and those after it still follow. After one that is
/// larger than what is left, nothing does.
#[derive(Clone, Debug)]
pub struct Units<'a> {
    /// What has not been taken yet.
    rest: &'a [u8],

    /// How many bytes the size before each unit has, or `None` if each comes after a start code.
    size_len: Option<SizeLen>,
}

impl Unit<'_> {
    /// Reads the first byte of a unit. `bytes` are all of it, without a start code or a size.
    ///
    /// # Errors
    ///
    /// If there are no bytes, or the first one is not that of a unit.
    pub const fn new(bytes: &[u8]) -> Result<Unit<'_>, Error> {
        let Some(&first) = bytes.first() else {
            return Err(Error::Short);
        };
        if first >= 0x80 {
            return Err(Error::Value("forbidden_zero_bit"));
        }
        Ok(Unit {
            kind: Kind::of(first & 0x1F),
            importance: first >> 5,
            bytes,
        })
    }

    /// Read SEI message framing, skipping payloads except for the
    /// [identifiers](Sei). Other kinds of unit return `None`.
    ///
    /// If a buffering period is present, the caller must check that this
    /// is the first SEI unit of the access unit and that its sequence matches
    /// the primary picture. This method does not decode HRD delay values.
    ///
    /// # Errors
    /// If the message framing or an identifier is invalid or a buffering
    /// period follows another message in this unit.
    //~ models itu-t-h264#7.3.2.3
    //~ models itu-t-h264#7.4.1.2
    pub fn sei(&self) -> Result<Option<Sei>, Error> {
        if self.kind != Kind::Information {
            return Ok(None);
        }
        let payload = self.payload();
        let mut rest = payload
            .strip_suffix(&[0x80])
            .ok_or(Error::Value("rbsp_trailing_bits"))?;
        let mut sei = Sei {
            messages: 0,
            buffering_period: None,
            unregistered: None,
            recovery_point: false,
        };
        loop {
            let kind = Self::sei_number(&mut rest)?;
            let size = Self::sei_number(&mut rest)?;
            let (message, next) = rest.split_at_checked(size).ok_or(Error::Short)?;
            sei.messages += 1;
            match kind {
                // D.1.2 and D.2.2. The unsigned Exp-Golomb identifier
                // precedes the pairs of initial delay and offset values.
                0 if sei.messages == 1 => {
                    sei.buffering_period =
                        Some(Bits::new(message)?.small(31, "seq_parameter_set_id")?);
                }
                0 => return Err(Error::Value("buffering_period")),
                5 => {
                    let uuid = message.first_chunk::<16>().ok_or(Error::Short)?;
                    if sei.messages == 1 && next.is_empty() {
                        sei.unregistered = Some(*uuid);
                    }
                }
                6 => sei.recovery_point = true,
                _ => {}
            }
            if next.is_empty() {
                return Ok(Some(sei));
            }
            rest = next;
        }
    }

    /// Both SEI type and size accumulate bytes until one is less than 255.
    fn sei_number(input: &mut &[u8]) -> Result<usize, Error> {
        let mut sum = 0_usize;
        loop {
            let (&byte, rest) = input.split_first().ok_or(Error::Short)?;
            *input = rest;
            sum = sum
                .checked_add(usize::from(byte))
                .ok_or(Error::Value("sei_message"))?;
            if byte != 255 {
                return Ok(sum);
            }
        }
    }

    /// What comes after the first byte, without the bytes that only keep it from looking like a start code
    /// (`emulation_prevention_three_byte`).
    pub(crate) fn payload(&self) -> Cow<'_, [u8]> {
        let bytes = self.bytes.get(1..).unwrap_or_default();
        let Some(first) = Self::next_escape(bytes, 0) else {
            return Cow::Borrowed(bytes);
        };
        let mut payload = Vec::with_capacity(bytes.len());
        payload.extend_from_slice(&bytes[..first]);
        let mut start = first + 1;
        while let Some(escape) = Self::next_escape(bytes, start) {
            payload.extend_from_slice(&bytes[start..escape]);
            start = escape + 1;
        }
        payload.extend_from_slice(&bytes[start..]);
        Cow::Owned(payload)
    }

    /// Where the first 3 after two zeros is, both of which are at `start` or later.
    fn next_escape(bytes: &[u8], start: usize) -> Option<usize> {
        let mut at = start + 2;
        while let Some(&byte) = bytes.get(at) {
            if byte > 3 {
                // Neither this byte nor the next two can end such three.
                at += 3;
            } else if byte == 3 && bytes[at - 2..at] == [0, 0] {
                return Some(at);
            } else {
                at += 1;
            }
        }
        None
    }
}

impl Kind {
    const fn of(number: u8) -> Self {
        match number {
            1 => Self::Slice,
            2..=4 => Self::Partition,
            5 => Self::IdrSlice,
            6 => Self::Information,
            7 => Self::SequenceSet,
            8 => Self::PictureSet,
            9 => Self::Delimiter,
            10 => Self::EndOfSequence,
            11 => Self::EndOfStream,
            12 => Self::Filler,
            other => Self::Other(other),
        }
    }
}

impl<'a> Units<'a> {
    /// The units of a packet from MP4 or Matroska, where the size of each comes before it. How many bytes that has
    /// is in the [`Setup`](crate::Setup) of the track.
    #[must_use]
    pub const fn sized(packet: &'a [u8], size_len: SizeLen) -> Self {
        Self {
            rest: packet,
            size_len: Some(size_len),
        }
    }

    /// The units of a stream in which each comes after a start code (annex B), as in files with nothing else and in
    /// MPEG transport streams.
    ///
    /// # Errors
    ///
    /// If something else comes first.
    pub fn after_start_codes(stream: &'a [u8]) -> Result<Self, Error> {
        let zeros = stream.iter().take_while(|&&byte| byte == 0).count();
        let rest = &stream[zeros..];
        match rest.first() {
            // Nothing but zeros, if at all.
            None => Ok(Self {
                rest,
                size_len: None,
            }),
            Some(1) if zeros >= 2 => Ok(Self {
                rest: &rest[1..],
                size_len: None,
            }),
            Some(_) => Err(Error::NoStart),
        }
    }

    /// The bytes of the next unit, whose size comes before it.
    fn next_sized(&mut self, size_len: SizeLen) -> Result<&'a [u8], Error> {
        let split = self.rest.split_at_checked(size_len as usize);
        let (size, rest) = split.ok_or(Error::Short)?;
        let size = size.iter();
        let size = size.fold(0_u32, |size, &byte| size * 256 + u32::from(byte));
        let size = usize::try_from(size).map_err(|_| Error::Short)?;
        let (unit, rest) = rest.split_at_checked(size).ok_or(Error::Short)?;
        self.rest = rest;
        Ok(unit)
    }

    /// The bytes of the next unit, whose start code has been taken already. Takes the one after it.
    fn next_after_start_code(&mut self) -> &'a [u8] {
        let (end, next) = Self::next_start_code(self.rest);
        let unit = &self.rest[..end];
        self.rest = &self.rest[next..];
        // No unit ends with zeros, so they belong to nothing.
        let zeros = unit.iter().rev().take_while(|&&byte| byte == 0).count();
        &unit[..end - zeros]
    }

    /// Where the next start code is, and where it ends. Without any, both are at the end.
    fn next_start_code(bytes: &[u8]) -> (usize, usize) {
        let mut at = 2;
        while let Some(&byte) = bytes.get(at) {
            if byte > 1 {
                // Neither this byte nor the next two can end one.
                at += 3;
            } else if byte == 1 && bytes[at - 2..at] == [0, 0] {
                return (at - 2, at + 1);
            } else {
                at += 1;
            }
        }
        (bytes.len(), bytes.len())
    }
}

/// How many bytes the size before each unit has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SizeLen {
    /// One byte.
    One = 1,

    /// Two bytes.
    Two,

    /// Three bytes. The standard has no such files, but nothing is unclear about them.
    Three,

    /// Four bytes, as in nearly all files.
    Four,
}

impl SizeLen {
    /// From the lowest two bits of a byte, which have one less.
    pub(crate) fn of(byte: u8) -> Self {
        [Self::One, Self::Two, Self::Three, Self::Four][usize::from(byte.bitand(3))]
    }
}

impl<'a> Iterator for Units<'a> {
    type Item = Result<Unit<'a>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let bytes = match self.size_len {
            Some(size_len) => self.next_sized(size_len),
            None => Ok(self.next_after_start_code()),
        };
        if bytes.is_err() {
            self.rest = &[];
        }
        Some(bytes.and_then(Unit::new))
    }
}

impl FusedIterator for Units<'_> {}
