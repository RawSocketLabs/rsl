//! Program association and program map sections, including their CRC.
//! Each section owns just the bytes that arrived. Iteration borrows them.

use alloc::boxed::Box;
use core::fmt;

use crate::Packet;

/// A complete PAT, PMT or private section.
/// Both current and announced versions are returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Section {
    /// Part or all of the transport's program directory.
    Association(Association),

    /// The complete definition of one program.
    Map(ProgramMap),

    /// A private section sharing a PID with program maps. Includes the
    /// table ID and length, and the CRC when using the long syntax.
    Private(Box<[u8]>),
}

impl Section {
    /// Largest section including the three-byte prefix and four-byte CRC.
    pub const MAX_SIZE: usize = 4096;

    /// Smaller limit on the PAT and PMT, also including prefix and CRC.
    pub const MAX_PROGRAM_SIZE: usize = 1024;

    /// Read exactly one section, starting with its table ID. Exclude the
    /// pointer, other sections and stuffing. Use [`crate::Sections`] to
    /// extract the sections from a sequence of transport packets.
    ///
    /// # Errors
    /// An unsupported table ID, invalid framing, invalid PID,
    /// incomplete descriptor, inconsistent numbering or incorrect CRC.
    pub fn read(bytes: &[u8]) -> Result<Self, SectionError> {
        if Self::size(bytes)? != bytes.len() {
            return Err(SectionError::Length);
        }
        if bytes[1] & 0x80 == 0 {
            return Ok(Self::Private(bytes.into()));
        }
        if bytes[5] & 0xc0 != 0xc0 {
            return Err(SectionError::Syntax);
        }
        if Self::checksum(bytes) != 0 {
            return Err(SectionError::Checksum);
        }
        if bytes[6] > bytes[7] {
            return Err(SectionError::Number);
        }
        match bytes[0] {
            0 => Association::read(bytes).map(Self::Association),
            2 => ProgramMap::read(bytes).map(Self::Map),
            _ => Ok(Self::Private(bytes.into())),
        }
    }

    /// Length including the first three bytes. Needs only the prefix.
    pub(crate) fn size(bytes: &[u8]) -> Result<usize, SectionError> {
        let &[id, high, low, ..] = bytes else {
            return Err(SectionError::Length);
        };
        let size = 3 + usize::from(u16::from_be_bytes([high & 0x0f, low]));
        let range = match id {
            0 | 2 if high & 0xf0 == 0xb0 => 12..=Self::MAX_PROGRAM_SIZE,

            // A private section can share a program map PID. The short
            // syntax has neither extended header nor CRC.
            0x40..=0xfe if high & 0x30 == 0x30 => {
                let minimum = if high & 0x80 == 0 { 3 } else { 12 };
                minimum..=Self::MAX_SIZE
            }
            0 | 2 | 0x40..=0xfe => return Err(SectionError::Syntax),
            _ => return Err(SectionError::Table(id)),
        };
        if !range.contains(&size) {
            return Err(SectionError::Length);
        }
        Ok(size)
    }

    /// The whole section, from the table ID through the CRC.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Association(table) => table.bytes(),
            Self::Map(table) => table.bytes(),
            Self::Private(bytes) => bytes,
        }
    }

    /// CRC-32, high bit first, all ones at the start and no final inversion.
    //~ models itu-t-h222-0#A.1
    pub(crate) fn checksum(bytes: &[u8]) -> u32 {
        const TABLE: [u32; 256] = {
            let mut table = [0; 256];
            let mut i = 0_u32;
            while i < 256 {
                let mut value = i << 24;
                let mut bit = 0;
                while bit < 8 {
                    value = (value << 1) ^ ((value >> 31) * 0x04c1_1db7);
                    bit += 1;
                }
                table[i as usize] = value;
                i += 1;
            }
            table
        };
        bytes.iter().fold(u32::MAX, |crc, &byte| {
            let top = crc.to_be_bytes()[0];
            (crc << 8) ^ TABLE[usize::from(top ^ byte)]
        })
    }
}

/// A reference to a program map, or to network information for number zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Program {
    /// User-assigned program number. Zero identifies the network table.
    pub number: u16,

    /// PID carrying the corresponding table.
    pub pid: u16,
}

impl Program {
    /// Whether this entry points to network information instead of a program.
    #[must_use]
    pub const fn is_network(self) -> bool {
        self.number == 0
    }

    /// Read a complete four-byte entry.
    fn read([a, b, c, d]: [u8; 4]) -> Self {
        Self {
            number: u16::from_be_bytes([a, b]),
            pid: u16::from_be_bytes([c & 0x1f, d]),
        }
    }
}

/// One section of the program association table (PAT), carried on PID zero.
/// A version is complete when every section through [`Self::last`] is present.
/// Uniqueness of program numbers is a property of that complete version.
//~ models itu-t-h222-0#2.4.4.6
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Association {
    /// Original bytes, validated at construction.
    bytes: Box<[u8]>,
}

impl Association {
    fn read(bytes: &[u8]) -> Result<Self, SectionError> {
        let (entries, rest) = bytes[8..bytes.len() - 4].as_chunks::<4>();
        if !rest.is_empty() {
            return Err(SectionError::Length);
        }
        // At most 253 entries. Keep the number list local to this
        // section, including the network entry, and sort it only once.
        let mut numbers = [0; (Section::MAX_PROGRAM_SIZE - 12) / 4];
        for (entry, number) in entries.iter().zip(&mut numbers) {
            if entry[2] & 0xe0 != 0xe0 {
                return Err(SectionError::Syntax);
            }
            let program = Program::read(*entry);
            *number = program.number;
            let pid = program.pid;
            if !(16..Packet::NULL).contains(&pid) {
                return Err(SectionError::Pid(pid));
            }
        }
        let numbers = &mut numbers[..entries.len()];
        numbers.sort_unstable();
        if let Some(pair) = numbers.windows(2).find(|pair| pair[0] == pair[1]) {
            return Err(SectionError::RepeatedProgram(pair[0]));
        }
        Ok(Self {
            bytes: bytes.into(),
        })
    }

    /// Original bytes, including the CRC.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The transport stream label.
    #[must_use]
    pub fn transport_stream_id(&self) -> u16 {
        u16::from_be_bytes([self.bytes[3], self.bytes[4]])
    }

    /// Five-bit version number of the entire association table.
    #[must_use]
    pub fn version(&self) -> u8 {
        (self.bytes[5] >> 1) & 31
    }

    /// True for a currently applicable table. False announces a future table.
    #[must_use]
    pub fn current(&self) -> bool {
        self.bytes[5] & 1 != 0
    }

    /// Zero-based section number.
    #[must_use]
    pub fn number(&self) -> u8 {
        self.bytes[6]
    }

    /// Number of the last section, inclusive.
    #[must_use]
    pub fn last(&self) -> u8 {
        self.bytes[7]
    }

    /// Entries in transmission order, including an optional network entry.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = Program> + '_ {
        self.bytes[8..self.bytes.len() - 4]
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(Program::read)
    }
}

/// A descriptor in a program map, including unrecognized tags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Descriptor<'a> {
    /// Tag as transmitted.
    pub tag: u8,

    /// Descriptor data, excluding the tag and length.
    pub data: &'a [u8],
}

/// Borrowed descriptors in transmission order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Descriptors<'a> {
    /// Remaining validated tag, length and data bytes.
    bytes: &'a [u8],
}

impl<'a> Descriptors<'a> {
    /// Raw bytes of the remaining descriptors, including tags and lengths.
    #[must_use]
    pub const fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    fn take(input: &mut &'a [u8]) -> Result<Self, SectionError> {
        let (&[high, low], rest) = input.split_first_chunk().ok_or(SectionError::Length)?;
        if high & 0xfc != 0xf0 {
            return Err(SectionError::Syntax);
        }
        let size = usize::from(u16::from_be_bytes([high & 3, low]));
        let (bytes, after) = rest.split_at_checked(size).ok_or(SectionError::Length)?;
        *input = after;
        Ok(Self { bytes })
    }

    fn check(mut self) -> Result<(), SectionError> {
        while !self.bytes.is_empty() {
            self.next().ok_or(SectionError::Descriptor)?;
        }
        Ok(())
    }
}

impl<'a> Iterator for Descriptors<'a> {
    type Item = Descriptor<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let (&[tag, size], rest) = self.bytes.split_first_chunk()?;
        let (data, after) = rest.split_at_checked(usize::from(size))?;
        self.bytes = after;
        Some(Descriptor { tag, data })
    }
}

/// A program element, with its original stream type and descriptors.
/// The stream type alone may be insufficient to identify the codec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stream<'a> {
    /// The stream type byte.
    pub stream_type: u8,

    /// PID of the corresponding program element.
    pub pid: u16,

    /// Descriptors attached to this element only.
    pub descriptors: Descriptors<'a>,
}

impl<'a> Stream<'a> {
    /// Timed audio and video assignments in table 2-34. The PMT can
    /// explicitly omit a clock for private streams.
    fn requires_clock(&self) -> bool {
        matches!(self.stream_type, 0x01..=0x04 | 0x0f..=0x11 | 0x1b..=0x26 | 0x28..=0x2b | 0x2d..=0x2e | 0x31..=0x36)
    }

    fn take(input: &mut &'a [u8]) -> Result<Self, SectionError> {
        let (&[stream_type, high, low], rest) =
            input.split_first_chunk().ok_or(SectionError::Length)?;
        if high & 0xe0 != 0xe0 {
            return Err(SectionError::Syntax);
        }
        let pid = u16::from_be_bytes([high & 31, low]);
        if !(16..Packet::NULL).contains(&pid) {
            return Err(SectionError::Pid(pid));
        }
        *input = rest;
        let descriptors = Descriptors::take(input)?;
        Ok(Self {
            stream_type,
            pid,
            descriptors,
        })
    }
}

/// One complete program map (PMT section). Several programs can use the
/// same map PID. Look up the program by [`Self::program_number`] as well.
//~ models itu-t-h222-0#2.4.4.10
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramMap {
    /// Original bytes, validated at construction.
    bytes: Box<[u8]>,

    /// First stream or the beginning of the CRC.
    streams_start: usize,
}

impl ProgramMap {
    fn read(bytes: &[u8]) -> Result<Self, SectionError> {
        if bytes.len() < 16 {
            return Err(SectionError::Length);
        }
        if bytes[3..5] == [0, 0] || bytes[6..8] != [0, 0] {
            return Err(SectionError::Number);
        }
        if bytes[8] & 0xe0 != 0xe0 {
            return Err(SectionError::Syntax);
        }
        let clock = Self::clock(bytes);
        if (2..16).contains(&clock) {
            return Err(SectionError::Pid(clock));
        }
        let mut body = &bytes[10..bytes.len() - 4];
        Descriptors::take(&mut body)?.check()?;
        let streams_start = bytes.len() - 4 - body.len();
        while !body.is_empty() {
            let stream = Stream::take(&mut body)?;
            if clock == Packet::NULL && stream.requires_clock() {
                return Err(SectionError::MissingClock);
            }
            stream.descriptors.check()?;
        }
        Ok(Self {
            bytes: bytes.into(),
            streams_start,
        })
    }

    fn clock(bytes: &[u8]) -> u16 {
        u16::from_be_bytes([bytes[8] & 31, bytes[9]])
    }

    /// Original bytes, including the CRC.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Number assigned by the PAT.
    #[must_use]
    pub fn program_number(&self) -> u16 {
        u16::from_be_bytes([self.bytes[3], self.bytes[4]])
    }

    /// Five-bit version number for this program.
    #[must_use]
    pub fn version(&self) -> u8 {
        (self.bytes[5] >> 1) & 31
    }

    /// Whether this map applies now.
    #[must_use]
    pub fn current(&self) -> bool {
        self.bytes[5] & 1 != 0
    }

    /// PID on which to read the program clock. The null PID signals no PCR.
    #[must_use]
    pub fn pcr_pid(&self) -> Option<u16> {
        let pid = Self::clock(&self.bytes);
        (pid != Packet::NULL).then_some(pid)
    }

    /// Descriptors applying to the whole program.
    #[must_use]
    pub fn descriptors(&self) -> Descriptors<'_> {
        Descriptors {
            bytes: &self.bytes[12..self.streams_start],
        }
    }

    /// All program elements, in order.
    pub fn streams(&self) -> impl Iterator<Item = Stream<'_>> {
        let mut body = &self.bytes[self.streams_start..self.bytes.len() - 4];
        core::iter::from_fn(move || Stream::take(&mut body).ok())
    }
}

/// Why a section could not be assembled or read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SectionError {
    /// The pointer failed to identify a new section in this payload.
    Pointer,

    /// A section ended prematurely at a new start, interruption or end of input.
    Incomplete,

    /// Bytes after a section and before a packet boundary were not all stuffing.
    Stuffing,

    /// A scrambled payload cannot supply program tables.
    Scrambled,

    /// An unsupported table ID or a table on the wrong PID.
    Table(u8),

    /// A section, entry or descriptor loop does not fit its declared length.
    Length,

    /// Unexpected syntax indicator, fixed bit or reserved bits.
    Syntax,

    /// Invalid program number or inconsistent section numbering.
    Number,

    /// PID outside the allowed range for this field.
    Pid(u16),

    /// Descriptor header or data would cross the end of its loop.
    Descriptor,

    /// Two sections of the same current version disagree.
    Conflict,

    /// A map on a tracked PID does not match the current PAT.
    Unannounced(u16),

    /// Two entries in one PAT version use the same program number.
    RepeatedProgram(u16),

    /// A timed program declared no PCR PID.
    MissingClock,

    /// The transmitted CRC does not match.
    Checksum,
}

impl fmt::Display for SectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Pointer => f.write_str("section pointer does not reach a new section"),
            Self::Incomplete => f.write_str("incomplete program table section"),
            Self::Stuffing => f.write_str("expected 0xff after the last section"),
            Self::Scrambled => f.write_str("scrambled program table payload"),
            Self::Table(id) => write!(f, "unexpected table ID {id:#04x}"),
            Self::Length => f.write_str("invalid program table length"),
            Self::Syntax => f.write_str("invalid program table syntax"),
            Self::Number => f.write_str("invalid program or section number"),
            Self::Pid(pid) => write!(f, "invalid table reference to PID {pid:#06x}"),
            Self::Descriptor => f.write_str("descriptor crosses its loop boundary"),
            Self::Conflict => f.write_str("inconsistent sections in one table version"),
            Self::Unannounced(number) => write!(f, "unexpected map for program {number}"),
            Self::RepeatedProgram(number) => write!(f, "repeated program number {number}"),
            Self::MissingClock => f.write_str("timed program has no clock PID"),
            Self::Checksum => f.write_str("program table CRC mismatch"),
        }
    }
}

impl core::error::Error for SectionError {}
