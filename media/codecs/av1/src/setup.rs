//! What files say of a track before its packets.

use core::ops::{BitAnd, Shr};

use crate::{Error, Units};

/// What MP4 (in the box `av1C`) and Matroska (in `CodecPrivate`) say of a track with AV1: the
/// `AV1CodecConfigurationRecord` of the AV1 Codec ISO Media File Format Binding.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Setup<'a> {
    /// How many packets have to be decoded before the first is shown, so that none comes too late
    /// (`initial_presentation_delay_minus_one` plus 1). `None` if the file doesn't say it.
    pub delay: Option<u8>,

    /// Units that come before those of any packet with a keyframe. If there is a sequence header, it is the first of
    /// them. The first packet has it as well.
    pub units: Units<'a>,
}

impl<'a> Setup<'a> {
    /// Reads one. What it says about the profile and the samples is in the sequence header as well.
    ///
    /// # Errors
    ///
    /// If it is of another version or ends too early.
    pub fn new(bytes: &'a [u8]) -> Result<Self, Error> {
        let &version = bytes.first().ok_or(Error::Short)?;
        // The highest bit is always set, so that this can't be taken for a unit.
        if version < 0x80 {
            return Err(Error::Value("marker"));
        }
        if version != 0x81 {
            return Err(Error::Version(version.bitand(0x7F)));
        }
        let ([.., delay], units) = bytes.split_first_chunk::<4>().ok_or(Error::Short)?;
        let has_delay = delay.shr(4_u32).bitand(1) == 1;
        Ok(Self {
            delay: has_delay.then_some(delay.bitand(0b1111) + 1),
            units: Units::new(units),
        })
    }
}
