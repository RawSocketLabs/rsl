//! Vorbis I setup and packet timing, sections 3–8 and appendix A.
//! Only the mode table is retained. Spectral synthesis needs the remaining setup tables.

/// Reads little-endian packed fields within a single complete Vorbis packet.
struct Bits<'a> {
    /// Packet bytes after the header signature, if any.
    bytes: &'a [u8],

    /// Offset of the next bit.
    at: usize,
}

impl Bits<'_> {
    fn skip(&mut self, count: usize) -> Option<()> {
        self.at = self.at.checked_add(count)?;
        (self.at <= self.bytes.len().checked_mul(8)?).then_some(())
    }

    fn read(&mut self, width: usize) -> Option<usize> {
        let start = self.at;
        self.skip(width)?;
        let mut value = 0;
        for (shift, at) in (start..self.at).enumerate() {
            value |= usize::from((self.bytes[at / 8] >> (at % 8)) & 1) << shift;
        }
        Some(value)
    }

    fn count(&mut self, width: usize) -> Option<usize> {
        Some(self.read(width)? + 1)
    }

    fn expect(&mut self, width: usize, value: usize) -> Option<()> {
        (self.read(width)? == value).then_some(())
    }

    fn index(&mut self, width: usize, count: usize) -> Option<usize> {
        let index = self.read(width)?;
        (index < count).then_some(index)
    }
}

/// The mode table used to recover block sizes without decoding spectral data.
pub(super) struct Modes {
    /// A set bit selects the long block for the corresponding mode.
    long: u64,

    /// Number of available modes.
    count: usize,
}

impl Modes {
    /// Setup packets may span pages. Bound the read and the setup parsing work.
    pub(super) const MAX_BYTES: u64 = 1 << 20;

    /// Walks the packed setup sections in order to reach the mode table.
    pub(super) fn read(packet: &[u8], channels: u8) -> Option<Self> {
        let bytes = packet.strip_prefix(b"\x05vorbis")?;
        let mut bits = Bits { bytes, at: 0 };
        let books = bits.count(8)?;
        for _ in 0..books {
            codebook(&mut bits)?;
        }
        for _ in 0..bits.count(6)? {
            bits.expect(16, 0)?;
        }
        let floors = bits.count(6)?;
        for _ in 0..floors {
            floor(&mut bits, books)?;
        }
        let residues = bits.count(6)?;
        for _ in 0..residues {
            residue(&mut bits, books)?;
        }
        let mappings = bits.count(6)?;
        for _ in 0..mappings {
            mapping(&mut bits, usize::from(channels), floors, residues)?;
        }
        let count = bits.count(6)?;
        let mut long = 0;
        for mode in 0..count {
            long |= (bits.read(1)? as u64) << mode;
            bits.expect(16, 0)?;
            bits.expect(16, 0)?;
            bits.index(8, mappings)?;
        }
        bits.expect(1, 1)?;
        Some(Self { long, count })
    }

    /// The selected block size. Long packets also carry two window flags.
    pub(super) fn block(&self, packet: &[u8], short: u32, long: u32) -> Option<u32> {
        let mut bits = Bits {
            bytes: packet,
            at: 0,
        };
        bits.expect(1, 0)?;
        let mode = bits.index(ilog(self.count - 1), self.count)?;
        if self.long & (1 << mode) == 0 {
            Some(short)
        } else {
            bits.skip(2)?;
            Some(long)
        }
    }
}

/// Number of bits in the unsigned representation, including zero bits for zero.
fn ilog(value: usize) -> usize {
    value.bit_width() as usize
}

/// Number of quantities in a type 1 lookup. Use integer roots to avoid rounding.
fn lookup_values(entries: usize, dimensions: usize) -> usize {
    let mut low = 1;
    let mut high = entries;
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        if mid
            .checked_pow(u32::try_from(dimensions).expect("16-bit field"))
            .is_some_and(|power| power <= entries)
        {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    low
}

/// Walks the codeword lengths and skips the optional vector lookup.
fn codebook(bits: &mut Bits<'_>) -> Option<()> {
    bits.expect(24, 0x56_43_42)?;
    let dimensions = bits.read(16)?;
    let entries = bits.read(24)?;
    if dimensions == 0 || entries == 0 {
        return None;
    }
    codeword_lengths(bits, entries)?;
    let values = match bits.read(4)? {
        0 => return Some(()),
        1 => lookup_values(entries, dimensions),
        2 => entries.checked_mul(dimensions)?,
        _ => return None,
    };
    bits.skip(64)?;
    let width = bits.count(4)?;
    bits.skip(1)?;
    bits.skip(values.checked_mul(width)?)
}

/// Checks Huffman tree occupancy under Vorbis I §3.2.1 and its single-entry erratum.
fn codeword_lengths(bits: &mut Bits<'_>, entries: usize) -> Option<()> {
    // Count leaves in units of a depth-32 slot, including whole ordered runs.
    const FULL_TREE: u64 = 1 << 32;
    let mut free = FULL_TREE;
    let mut used = 0;
    if bits.read(1)? == 1 {
        let first = bits.count(5)?;
        for length in first..=32 {
            if used == entries {
                break;
            }
            let remaining = entries - used;
            let count = bits.index(ilog(remaining), remaining + 1)?;
            free = free.checked_sub((count as u64) << (32 - length))?;
            used += count;
        }
        if used != entries {
            return None;
        }
    } else {
        let sparse = bits.read(1)? == 1;
        for _ in 0..entries {
            if !sparse || bits.read(1)? == 1 {
                let length = bits.count(5)?;
                free = free.checked_sub(1 << (32 - length))?;
                used += 1;
            }
        }
    }
    (free == 0 || (used == 1 && free == FULL_TREE / 2)).then_some(())
}

/// Walks a floor 0 or floor 1 configuration.
fn floor(bits: &mut Bits<'_>, books: usize) -> Option<()> {
    match bits.read(16)? {
        0 => {
            bits.skip(8 + 16 + 16 + 6 + 8)?;
            for _ in 0..bits.count(4)? {
                bits.index(8, books)?;
            }
        }
        1 => {
            let mut partitions = [0; 31];
            let partitions = &mut partitions[..bits.read(5)?];
            for class in &mut *partitions {
                *class = bits.read(4)?;
            }
            let mut dimensions = [0; 16];
            if let Some(&last) = partitions.iter().max() {
                for dimension in &mut dimensions[..=last] {
                    *dimension = bits.count(3)?;
                    let subclasses = bits.read(2)?;
                    if subclasses != 0 {
                        bits.index(8, books)?;
                    }
                    for _ in 0..(1 << subclasses) {
                        bits.index(8, books + 1)?;
                    }
                }
            }
            bits.skip(2)?;
            let range = bits.read(4)?;
            for &class in partitions.iter() {
                bits.skip(range * dimensions[class])?;
            }
        }
        _ => return None,
    }
    Some(())
}

/// Walks a residue configuration and validates its codebook references.
fn residue(bits: &mut Bits<'_>, books: usize) -> Option<()> {
    bits.index(16, 3)?;
    bits.skip(72)?;
    let mut cascades = [0; 64];
    let cascades = &mut cascades[..bits.count(6)?];
    bits.index(8, books)?;
    for cascade in &mut *cascades {
        let low = bits.read(3)?;
        let high = if bits.read(1)? == 1 { bits.read(5)? } else { 0 };
        *cascade = (high << 3) | low;
    }
    for cascade in cascades {
        for _ in 0..cascade.count_ones() {
            bits.index(8, books)?;
        }
    }
    Some(())
}

/// Walks mapping 0, including any channel coupling and submap assignments.
fn mapping(bits: &mut Bits<'_>, channels: usize, floors: usize, residues: usize) -> Option<()> {
    bits.expect(16, 0)?;
    let submaps = if bits.read(1)? == 1 {
        bits.count(4)?
    } else {
        1
    };
    if bits.read(1)? == 1 {
        let width = ilog(channels.checked_sub(1)?);
        for _ in 0..bits.count(8)? {
            let magnitude = bits.index(width, channels)?;
            let angle = bits.index(width, channels)?;
            if magnitude == angle {
                return None;
            }
        }
    }
    bits.expect(2, 0)?;
    if submaps > 1 {
        for _ in 0..channels {
            bits.index(4, submaps)?;
        }
    }
    for _ in 0..submaps {
        bits.skip(8)?;
        bits.index(8, floors)?;
        bits.index(8, residues)?;
    }
    Some(())
}
