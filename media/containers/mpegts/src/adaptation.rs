//! Fields between a transport packet header and its payload.

use crate::Error;

/// A program clock reference (PCR) or original reference (OPCR).
/// One tick of the 33-bit base contains 300 ticks of the extension.
//~ models itu-t-h222-0#2.4.3.5
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockReference {
    /// Whole 90 kHz ticks.
    base: u64,

    /// Remaining ticks at 27 MHz.
    extension: u16,
}

impl ClockReference {
    /// Number of 27 MHz ticks before the stored clock wraps to zero.
    pub const PERIOD: u64 = (1_u64 << 33) * 300;

    /// Base as stored, without unwrapping.
    #[must_use]
    pub const fn base(self) -> u64 {
        self.base
    }

    /// The nine-bit extension, in the range 0 through 299.
    #[must_use]
    pub const fn extension(self) -> u16 {
        self.extension
    }

    /// Both parts together at 27 MHz.
    #[must_use]
    pub const fn ticks(self) -> u64 {
        self.base * 300 + self.extension as u64
    }

    /// Read six bytes when signalled. The six reserved bits between
    /// the fields stay in the original transport packet.
    fn read(input: &mut &[u8], present: bool) -> Result<Option<Self>, Error> {
        if !present {
            return Ok(None);
        }
        let (&[a, b, c, d, split, low], rest) =
            input.split_first_chunk().ok_or(Error::ShortAdaptation)?;
        *input = rest;
        let base = u64::from(u32::from_be_bytes([a, b, c, d])) * 2 + u64::from(split >> 7);
        let extension = u16::from_be_bytes([split & 1, low]);
        if extension >= 300 {
            return Err(Error::ClockExtension(extension));
        }
        Ok(Some(Self { base, extension }))
    }
}

/// Optional timing, random access and private data of one transport packet.
/// A zero-length adaptation field is distinct from a missing one.
//~ models itu-t-h222-0#2.4.3.4
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Adaptation<'a> {
    /// The flags byte, absent in a zero-length field.
    pub flags: Option<u8>,

    /// Program clock reference.
    pub pcr: Option<ClockReference>,

    /// Original program clock reference.
    pub opcr: Option<ClockReference>,

    /// Signed distance to a splice point, in packets with this PID.
    pub splice_countdown: Option<i8>,

    /// Transport private data, without its length byte.
    pub private_data: Option<&'a [u8]>,

    /// Extension bytes, without their length. Their internal timing
    /// fields and descriptors are kept verbatim.
    pub extension: Option<&'a [u8]>,

    /// Trailing 0xff bytes, excluding the adaptation field's length byte.
    pub stuffing: usize,
}

impl<'a> Adaptation<'a> {
    /// Parse exactly the bytes following the length field.
    pub(crate) fn read(mut body: &'a [u8]) -> Result<Self, Error> {
        let Some(&flags) = body.split_off_first() else {
            return Ok(Self::default());
        };
        let pcr = ClockReference::read(&mut body, flags & 0x10 != 0)?;
        let opcr = ClockReference::read(&mut body, flags & 0x08 != 0)?;
        let splice_countdown = if flags & 0x04 != 0 {
            let tick = body.split_off_first().ok_or(Error::ShortAdaptation)?;
            Some(tick.cast_signed())
        } else {
            None
        };
        let private_data = Self::field(&mut body, flags & 0x02 != 0)?;
        let extension = Self::field(&mut body, flags & 0x01 != 0)?;
        if body.iter().any(|&byte| byte != 0xff) {
            return Err(Error::Stuffing);
        }
        Ok(Self {
            flags: Some(flags),
            pcr,
            opcr,
            splice_countdown,
            private_data,
            extension,
            stuffing: body.len(),
        })
    }

    /// One length-prefixed sequence of bytes, if its flag is set.
    fn field(input: &mut &'a [u8], present: bool) -> Result<Option<&'a [u8]>, Error> {
        if !present {
            return Ok(None);
        }
        let &length = input.split_off_first().ok_or(Error::ShortAdaptation)?;
        let bytes = input
            .split_off(..usize::from(length))
            .ok_or(Error::ShortAdaptation)?;
        Ok(Some(bytes))
    }

    /// A discontinuity in the program clock or continuity counter is signalled.
    #[must_use]
    pub fn discontinuity(&self) -> bool {
        self.flags.is_some_and(|flags| flags & 0x80 != 0)
    }

    /// The transport's random access indicator. The codec can impose
    /// additional conditions before decoding can begin.
    #[must_use]
    pub fn random_access(&self) -> bool {
        self.flags.is_some_and(|flags| flags & 0x40 != 0)
    }

    /// The elementary stream priority flag.
    #[must_use]
    pub fn priority(&self) -> bool {
        self.flags.is_some_and(|flags| flags & 0x20 != 0)
    }
}
