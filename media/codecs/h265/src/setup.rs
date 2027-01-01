//! The HEVC decoder configuration in a track (ISO/IEC 14496-15).

use alloc::vec::Vec;

use crate::{Error, Kind, ProfileTierLevel, SizeLen, Unit, Units};

/// A version 1 `HEVCDecoderConfigurationRecord`, the body of `hvcC` in MP4 or
/// `CodecPrivate` for HEVC in Matroska.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Setup<'a> {
    /// The general profile, tier and level declared by the track.
    pub profile: ProfileTierLevel,

    /// How many bytes give the length of each unit in a packet.
    pub size_len: SizeLen,

    /// The arrays in stored order, including empty ones. Only their descriptions
    /// are allocated, at most 255 of them.
    pub arrays: Vec<Array<'a>>,

    /// Any bytes following the declared arrays, kept for a copier.
    pub extra: &'a [u8],
}

/// A set of units of the same kind in the decoder configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Array<'a> {
    /// Position of the array's first byte in the configuration record.
    pub offset: usize,

    /// Type common to every unit in this array.
    pub kind: Kind,

    /// Whether this array claims to contain all the units of this kind
    /// (`array_completeness`).
    pub complete: bool,

    /// Declared number of units, which may be zero.
    pub count: u16,

    /// The original units with their two-byte sizes, without the array header.
    data: &'a [u8],
}

impl<'a> Setup<'a> {
    /// Read just the general profile, tier and level for inspection or a
    /// codec string. Only the 23-byte fixed header is needed, even if the
    /// record lists arrays. Use [`Self::new`] to check those as well.
    ///
    /// # Errors
    ///
    /// If the version is unknown or the fixed header is truncated.
    pub fn profile(bytes: &[u8]) -> Result<ProfileTierLevel, Error> {
        let (header, _) = Self::prefix(bytes)?;
        ProfileTierLevel::read(&header[1..])
    }

    fn prefix(bytes: &[u8]) -> Result<(&[u8; 23], &[u8]), Error> {
        let &version = bytes.first().ok_or(Error::Short)?;
        if version != 1 {
            return Err(Error::Version(version));
        }
        bytes.split_first_chunk().ok_or(Error::Short)
    }

    /// Reads one configuration. Checks the framing and header of every unit
    /// against its array. Parameter sets can refer to one another in any order,
    /// so this does not interpret their payloads.
    ///
    /// # Errors
    ///
    /// If the version is unknown, a field or unit is cut short, or a unit has
    /// a bad header or does not belong in its array.
    pub fn new(bytes: &'a [u8]) -> Result<Self, Error> {
        let (header, mut rest) = Self::prefix(bytes)?;
        let profile = ProfileTierLevel::read(&header[1..])?;
        let widths = [SizeLen::One, SizeLen::Two, SizeLen::Three, SizeLen::Four];
        let size_len = widths[usize::from(header[21] & 3)];
        let mut arrays = Vec::with_capacity(usize::from(header[22]));
        for _ in 0..header[22] {
            let offset = bytes.len() - rest.len();
            let (&[tag, high, low], data) = rest.split_first_chunk().ok_or(Error::Short)?;
            let kind = Kind::of(tag & 63);
            let complete = tag & 128 != 0;
            let count = u16::from_be_bytes([high, low]);
            rest = data;
            for _ in 0..count {
                let (&length, body) = rest.split_first_chunk().ok_or(Error::Short)?;
                let size = usize::from(u16::from_be_bytes(length));
                let (unit, next) = body.split_at_checked(size).ok_or(Error::Short)?;
                if Unit::new(unit)?.kind != kind {
                    return Err(Error::Value("NAL_unit_type"));
                }
                rest = next;
            }
            arrays.push(Array {
                offset,
                kind,
                complete,
                count,
                data: &data[..data.len() - rest.len()],
            });
        }
        Ok(Self {
            profile,
            size_len,
            arrays,
            extra: rest,
        })
    }
}

impl<'a> Array<'a> {
    /// All units in this array. Their sizes always take two bytes, independent
    /// of [`Setup::size_len`]. Their headers were checked by [`Setup::new`].
    #[must_use]
    pub const fn units(&self) -> Units<'a> {
        Units::sized(self.data, SizeLen::Two)
    }
}
