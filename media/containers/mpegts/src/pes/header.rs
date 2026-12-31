//! The common audio and video PES header. All input offsets refer to the
//! start of its three-byte prefix, even if it crosses transport packets.

use alloc::boxed::Box;

use super::PesError;

/// A complete packetized elementary stream header, exactly as transmitted.
/// The header includes any optional fields and stuffing. The packet data
/// follows the header and can span an arbitrary number of transport packets.
//~ models itu-t-h222-0#2.4.3.6
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PesHeader {
    /// Fixed and optional bytes checked before construction.
    bytes: Box<[u8]>,
}

impl PesHeader {
    /// Largest possible header for the supported audio and video IDs.
    pub const MAX_SIZE: usize = 9 + 255;

    /// Number of ticks at 90 kHz before a timestamp wraps back to zero.
    pub const PERIOD: u64 = 1 << 33;

    /// Read one header at the beginning of `input`. Bytes after the header
    /// are ignored. The stream ID must be an audio ID (0xc0 through 0xdf)
    /// or a video ID (0xe0 through 0xef). The scrambling bits are preserved.
    ///
    /// Checks the framing of optional fields. The contents of embedded
    /// packs, private data and any previous packet CRC stay uninterpreted.
    ///
    /// # Errors
    /// [`PesError::Need`] gives the next required input length. Other errors
    /// indicate an invalid header or unsupported stream ID.
    pub fn read(input: &[u8]) -> Result<Self, PesError> {
        let size = Self::size(input)?;
        let bytes = input.get(..size).ok_or(PesError::Need(size))?;
        Self::optional(bytes[7], &bytes[9..])?;
        Ok(Self {
            bytes: bytes.into(),
        })
    }

    /// Determine the header size before copying any optional bytes.
    pub(super) fn size(input: &[u8]) -> Result<usize, PesError> {
        let prefix = input.first_chunk::<6>().ok_or(PesError::Need(6))?;
        if prefix[..3] != [0, 0, 1] {
            return Err(PesError::Prefix);
        }
        let id = prefix[3];
        if !(0xc0..=0xef).contains(&id) {
            return Err(PesError::StreamId(id));
        }
        let length = u16::from_be_bytes([prefix[4], prefix[5]]);
        if (length == 0 && id < 0xe0) || matches!(length, 1 | 2) {
            return Err(PesError::Length);
        }
        let header = input.first_chunk::<9>().ok_or(PesError::Need(9))?;
        if header[6] & 0xc0 != 0x80 || header[7] >> 6 == 1 {
            return Err(PesError::Flags);
        }
        if length != 0 && length < 3 + u16::from(header[8]) {
            return Err(PesError::Length);
        }
        Ok(9 + usize::from(header[8]))
    }

    /// Original header bytes, starting with the prefix 00 00 01.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Audio or video stream ID. The program map supplies the codec.
    #[must_use]
    pub fn stream_id(&self) -> u8 {
        self.bytes[3]
    }

    /// Stored PES packet length. The count starts after this field.
    /// A video packet can leave it unspecified by writing zero.
    #[must_use]
    pub fn packet_length(&self) -> u16 {
        u16::from_be_bytes([self.bytes[4], self.bytes[5]])
    }

    /// Byte count after the header. `Some(0)` means an empty payload.
    /// `None` means a video payload of unspecified length.
    #[must_use]
    pub fn payload_len(&self) -> Option<u16> {
        self.packet_length()
            .checked_sub(3 + u16::from(self.bytes[8]))
    }

    /// PES scrambling control. Zero means clear.
    #[must_use]
    pub fn scrambling(&self) -> u8 {
        (self.bytes[6] >> 4) & 3
    }

    /// The transmitted data alignment indicator. Its precise meaning
    /// depends on the stream type and data alignment descriptor.
    #[must_use]
    pub fn aligned(&self) -> bool {
        self.bytes[6] & 4 != 0
    }

    /// Stored presentation timestamp in 90 kHz ticks, without unwrapping.
    /// For audio, this times the first access unit starting in this PES.
    /// For H.262, it times the unit containing the first picture start code
    /// beginning here. The mapping depends on the codec.
    #[must_use]
    pub fn pts(&self) -> Option<u64> {
        (self.bytes[7] & 0x80 != 0).then(|| Self::timestamp(&self.bytes[9..14]))
    }

    /// Stored decoding timestamp in 90 kHz ticks. An absent DTS stays
    /// absent even when a decoder can infer it from the PTS.
    #[must_use]
    pub fn dts(&self) -> Option<u64> {
        (self.bytes[7] & 0x40 != 0).then(|| Self::timestamp(&self.bytes[14..19]))
    }

    /// Unpack the three pieces between the prefix and marker bits.
    fn timestamp(field: &[u8]) -> u64 {
        let high = u64::from((field[0] >> 1) & 7);
        let middle = u16::from_be_bytes([field[1], field[2]]) >> 1;
        let low = u16::from_be_bytes([field[3], field[4]]) >> 1;
        (high << 30) | (u64::from(middle) << 15) | u64::from(low)
    }

    fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Result<&'a [u8], PesError> {
        bytes.split_off(..n).ok_or(PesError::Length)
    }

    fn check_timestamp(bytes: &mut &[u8], prefix: u8) -> Result<(), PesError> {
        let field = Self::take(bytes, 5)?;
        if field[0] >> 4 != prefix || field[0] & field[2] & field[4] & 1 == 0 {
            return Err(PesError::Timestamp);
        }
        Ok(())
    }

    /// Consume the indicated optional fields, leaving only header stuffing.
    //~ models itu-t-h222-0#2.4.3.7
    fn optional(flags: u8, mut bytes: &[u8]) -> Result<(), PesError> {
        if flags & 0x80 != 0 {
            Self::check_timestamp(&mut bytes, flags >> 6)?;
        }
        if flags & 0x40 != 0 {
            Self::check_timestamp(&mut bytes, 1)?;
        }
        if flags & 0x20 != 0 {
            let field = Self::take(&mut bytes, 6)?;
            let extension = (u16::from_be_bytes([field[4], field[5]]) >> 1) & 0x1ff;
            if field[0] & 0xc0 != 0xc0
                || field[0] & field[2] & field[4] & 4 == 0
                || field[5] & 1 == 0
                || extension >= 300
            {
                return Err(PesError::Clock);
            }
        }
        if flags & 0x10 != 0 {
            let rate = Self::take(&mut bytes, 3)?;
            if rate[0] & 0x80 == 0 || rate[2] & 1 == 0 || rate == [0x80, 0, 1] {
                return Err(PesError::Rate);
            }
        }
        if flags & 8 != 0 {
            Self::take(&mut bytes, 1)?;
        }
        if flags & 4 != 0 && Self::take(&mut bytes, 1)?[0] & 0x80 == 0 {
            return Err(PesError::Flags);
        }
        if flags & 2 != 0 {
            Self::take(&mut bytes, 2)?;
        }
        if flags & 1 != 0 {
            Self::extension(&mut bytes)?;
        }
        if bytes.len() > 32 || bytes.iter().any(|&b| b != 0xff) {
            return Err(PesError::Stuffing);
        }
        Ok(())
    }

    fn extension(bytes: &mut &[u8]) -> Result<(), PesError> {
        let flags = Self::take(bytes, 1)?[0];
        if flags & 0x0e != 0x0e {
            return Err(PesError::Flags);
        }
        if flags & 0x80 != 0 {
            Self::take(bytes, 16)?;
        }
        if flags & 0x40 != 0 {
            let length = Self::take(bytes, 1)?[0];
            Self::take(bytes, usize::from(length))?;
        }
        if flags & 0x20 != 0 {
            let sequence = Self::take(bytes, 2)?;
            if sequence[0] & sequence[1] & 0x80 == 0 {
                return Err(PesError::Flags);
            }
        }
        if flags & 0x10 != 0 && Self::take(bytes, 2)?[0] >> 6 != 1 {
            return Err(PesError::Flags);
        }
        if flags & 1 != 0 {
            let length = Self::take(bytes, 1)?[0];
            if length & 0x80 == 0 {
                return Err(PesError::Flags);
            }
            let mut extra = Self::take(bytes, usize::from(length & 0x7f))?;
            let id = Self::take(&mut extra, 1)?[0];
            // The stream ID extension is restricted to ID 0xfd. For the
            // supported IDs the only defined alternative carries TREF.
            if id != 0xfe {
                return Err(PesError::Flags);
            }
            Self::check_timestamp(&mut extra, 15)?;
            if extra.iter().any(|&b| b != 0xff) {
                return Err(PesError::Flags);
            }
        }
        Ok(())
    }
}
