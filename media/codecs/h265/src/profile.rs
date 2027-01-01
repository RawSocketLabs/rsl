//! The common 96 bits of `profile_tier_level` and the file configuration.

use crate::Error;
use crate::bits::Bits;

/// The general profile, tier and level of an HEVC stream (section 7.3.3).
/// Keep the bit ordering of the parameter set and configuration record.
/// A codec string writes the compatibility bits in the opposite order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProfileTierLevel {
    /// Namespace of the profile number (`general_profile_space`).
    pub space: u8,

    /// Profile number (`general_profile_idc`).
    pub profile: u8,

    /// High tier if set, Main tier otherwise (`general_tier_flag`).
    pub high_tier: bool,

    /// Profile compatibility flags in wire order, with flag 0 in the top bit.
    pub compatibility: u32,

    /// The six bytes starting with the progressive and interlaced source flags.
    /// Later flags depend on the profile.
    pub constraints: [u8; 6],

    /// The stored `general_level_idc`, for example 153 for level 5.1.
    pub level: u8,
}

impl ProfileTierLevel {
    /// The flags that follow the profile number, including reserved positions.
    /// Returns false outside the 32 positions. Does not infer compatibility
    /// from the declared profile if the corresponding flag is clear.
    #[must_use]
    pub const fn compatible_with(&self, profile: u8) -> bool {
        profile < 32 && self.compatibility & (0x8000_0000 >> profile) != 0
    }

    /// In a base-layer parameter set the general profile starts on a byte
    /// boundary. Each lower temporal sublayer can also have a profile (88
    /// bits) and a level (8 bits), independently. The flags always fill
    /// two bytes when any lower sublayer exists.
    pub(crate) fn in_set(bits: &mut Bits<'_>, sublayers: u8) -> Result<Self, Error> {
        let general = Self::read(bits.aligned::<12>()?)?;
        if sublayers > 1 {
            let mut flags = bits.take(16)?;
            for _ in 1..sublayers {
                if flags & 0x8000 != 0 {
                    bits.skip(88)?;
                }
                if flags & 0x4000 != 0 {
                    bits.skip(8)?;
                }
                flags <<= 2;
            }
        }
        Ok(general)
    }

    /// Read the twelve bytes shared by the file and the general profile in a
    /// parameter set. A reader can report even a profile it cannot decode.
    pub(crate) fn read(bytes: &[u8]) -> Result<Self, Error> {
        let (&first, rest) = bytes.split_first().ok_or(Error::Short)?;
        let (&compatibility, rest) = rest.split_first_chunk().ok_or(Error::Short)?;
        let (&constraints, rest) = rest.split_first_chunk().ok_or(Error::Short)?;
        let &level = rest.first().ok_or(Error::Short)?;
        Ok(Self {
            space: first >> 6,
            profile: first & 31,
            high_tier: first & 32 != 0,
            compatibility: u32::from_be_bytes(compatibility),
            constraints,
            level,
        })
    }
}
