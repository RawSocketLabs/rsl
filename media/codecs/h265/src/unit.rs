//! NAL headers and raw byte sequences (sections 7.3.1 and 7.4.2).

use alloc::borrow::Cow;
use alloc::vec::Vec;

use crate::Error;

/// A network abstraction layer (NAL) unit with its stored header and payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Unit<'a> {
    /// What the payload contains.
    pub kind: Kind,

    /// Layer identifier (`nuh_layer_id`), from 0 to 62. Zero is the base layer.
    pub layer: u8,

    /// Temporal sublayer (`TemporalId`), from 0 to 6.
    pub temporal: u8,

    /// Exact stored unit, without its size or start code.
    pub bytes: &'a [u8],
}

/// What a unit contains (`nal_unit_type`, table 7-1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Kind {
    /// Coded slice segment. The number distinguishes trailing (0 to 5), leading
    /// (6 to 9) and random access pictures (16 to 21), including IDR (19 and 20).
    Slice(u8),

    /// 32, video parameter set.
    VideoSet,

    /// 33, sequence parameter set.
    SequenceSet,

    /// 34, picture parameter set.
    PictureSet,

    /// 35, access unit delimiter.
    Delimiter,

    /// 36, end of a coded video sequence.
    EndOfSequence,

    /// 37, end of the bitstream.
    EndOfStream,

    /// 38, filler data.
    Filler,

    /// 39, supplemental enhancement information before the slices.
    PrefixSei,

    /// 40, supplemental enhancement information after the slices.
    SuffixSei,

    /// Reserved or unspecified type, with its original number.
    Other(u8),
}

impl Kind {
    pub(crate) const fn of(number: u8) -> Self {
        match number {
            0..=9 | 16..=21 => Self::Slice(number),
            32 => Self::VideoSet,
            33 => Self::SequenceSet,
            34 => Self::PictureSet,
            35 => Self::Delimiter,
            36 => Self::EndOfSequence,
            37 => Self::EndOfStream,
            38 => Self::Filler,
            39 => Self::PrefixSei,
            40 => Self::SuffixSei,
            other => Self::Other(other),
        }
    }
}

impl<'a> Unit<'a> {
    /// Reads the two-byte header. The payload stays in its stored form until
    /// [`Self::payload`] is called. Checks that depend on other units in the
    /// access unit are left to the caller.
    ///
    /// # Errors
    ///
    /// If a header byte is missing or a layer or temporal identifier is
    /// forbidden for this type of unit.
    pub const fn new(bytes: &'a [u8]) -> Result<Self, Error> {
        let &[first, second, ..] = bytes else {
            return Err(Error::Short);
        };
        if first >= 0x80 {
            return Err(Error::Value("forbidden_zero_bit"));
        }
        let number = first >> 1;
        let layer = ((first & 1) << 5) | (second >> 3);
        if layer == 63 || (number == 37 && layer != 0) {
            return Err(Error::Value("nuh_layer_id"));
        }
        let Some(temporal) = (second & 7).checked_sub(1) else {
            return Err(Error::Value("nuh_temporal_id_plus1"));
        };
        let base_only = matches!(number, 16..=23 | 32 | 33 | 36 | 37);
        let above_base = matches!(number, 2 | 3) || (layer == 0 && matches!(number, 4 | 5));
        if (base_only && temporal != 0) || (above_base && temporal == 0) {
            return Err(Error::Value("TemporalId"));
        }
        Ok(Self {
            kind: Kind::of(number),
            layer,
            temporal,
            bytes,
        })
    }

    /// Check the kind and the bound before allocating any unescaped data.
    /// Layer-specific structures can use different syntax at the same ID.
    pub(crate) fn parameter(&self, expected: Kind) -> Result<Cow<'a, [u8]>, Error> {
        if self.kind != expected {
            return Err(Error::Value("nal_unit_type"));
        }
        if self.layer != 0 {
            return Err(Error::Layer(self.layer));
        }
        if self.bytes.len() > 32 << 20 {
            return Err(Error::Long(self.bytes.len()));
        }
        self.payload()
    }

    /// The raw byte sequence payload (RBSP), including any trailing bits and
    /// CABAC zero words. Borrows the original payload when no escape needs
    /// removing. Otherwise the copy takes at most the stored payload size.
    ///
    /// # Errors
    ///
    /// If the unit ends in zero, contains a forbidden byte sequence, or
    /// there is no room for the copy. Payload syntax is left to its reader.
    pub fn payload(&self) -> Result<Cow<'a, [u8]>, Error> {
        self.payload_limited(u64::MAX)
    }

    pub(crate) fn payload_limited(&self, most: u64) -> Result<Cow<'a, [u8]>, Error> {
        let bytes = self.bytes.get(2..).ok_or(Error::Short)?;
        if bytes.last() == Some(&0) {
            return Err(Error::Value("last NAL unit byte"));
        }
        let Some(first) = escape(bytes)? else {
            return Ok(Cow::Borrowed(bytes));
        };
        if bytes.len() as u64 > most {
            return Err(Error::Limit("slice payload storage"));
        }
        let mut raw = Vec::new();
        raw.try_reserve_exact(bytes.len())
            .map_err(|_| Error::Allocation)?;
        raw.extend_from_slice(&bytes[..first]);
        let mut rest = &bytes[first + 1..];
        while let Some(at) = escape(rest)? {
            raw.extend_from_slice(&rest[..at]);
            rest = &rest[at + 1..];
        }
        raw.extend_from_slice(rest);
        Ok(Cow::Owned(raw))
    }
}

/// The next emulation prevention byte. A final 00 00 03 is how an encoder
/// can end the payload in a pair of zeros without ending the unit in zero.
pub(crate) fn escape(bytes: &[u8]) -> Result<Option<usize>, Error> {
    let mut at = 2;
    while let Some(&byte) = bytes.get(at) {
        if byte > 3 {
            // Neither of the next two bytes can have two zeros before it.
            at += 3;
        } else if bytes[at - 2..at] == [0, 0] {
            if byte != 3 || bytes.get(at + 1).is_some_and(|&next| next > 3) {
                return Err(Error::Value("emulation_prevention_three_byte"));
            }
            return Ok(Some(at));
        } else {
            at += 1;
        }
    }
    Ok(None)
}
