//! What files say of a track before its packets.

use alloc::vec::Vec;
use core::ops::BitAnd;

use crate::{Error, Kind, SizeLen, Unit};

/// What MP4 (in the box `avcC`) and Matroska (in `CodecPrivate`) say of a track with H.264: the
/// `AVCDecoderConfigurationRecord` of ISO/IEC 14496-15.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Setup<'a> {
    /// How the units of a packet are told apart.
    pub size_len: SizeLen,

    /// The parameter sets of the track. Its packets may have more.
    pub sets: Vec<Unit<'a>>,
}

impl<'a> Setup<'a> {
    /// Reads one. What it says about the profile is in the parameter sets as well, and so is most of what may follow
    /// them. Only the extensions of sequence parameter sets, for pictures with transparency, are skipped.
    ///
    /// # Errors
    ///
    /// If it is of another version, ends too early, or has something else than parameter sets.
    pub fn new(bytes: &'a [u8]) -> Result<Self, Error> {
        let &version = bytes.first().ok_or(Error::Short)?;
        if version != 1 {
            return Err(Error::Version(version));
        }
        let (start, rest) = bytes.split_first_chunk::<6>().ok_or(Error::Short)?;
        let mut sets = Vec::new();
        // The subset ones, for the pictures of a second eye, have the number 15.
        let kinds = [Kind::SequenceSet, Kind::Other(15)];
        let rest = Self::take(start[5].bitand(0x1F), &kinds, rest, &mut sets)?;
        let (&count, rest) = rest.split_first().ok_or(Error::Short)?;
        Self::take(count, &[Kind::PictureSet], rest, &mut sets)?;
        Ok(Self {
            size_len: SizeLen::of(start[4]),
            sets,
        })
    }

    /// Moves so many units of these kinds from the start of `bytes` into `sets`, and gives what follows.
    fn take(
        count: u8,
        kinds: &[Kind],
        bytes: &'a [u8],
        sets: &mut Vec<Unit<'a>>,
    ) -> Result<&'a [u8], Error> {
        let mut rest = bytes;
        for _ in 0..count {
            let (&size, after) = rest.split_first_chunk().ok_or(Error::Short)?;
            let size = u16::from_be_bytes(size).into();
            let (unit, after) = after.split_at_checked(size).ok_or(Error::Short)?;
            let unit = Unit::new(unit)?;
            if !kinds.contains(&unit.kind) {
                return Err(Error::Value("nal_unit_type of a parameter set"));
            }
            sets.push(unit);
            rest = after;
        }
        Ok(rest)
    }
}
