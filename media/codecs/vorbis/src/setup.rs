//! Vorbis I setup and packet timing, sections 3–8 and appendix A.
use crate::spectral::{Book, Class, Floor, Lookup, Mapping, Residue};
use alloc::vec::Vec;

/// Reads little-endian packed fields within a single complete Vorbis packet.
pub(crate) struct Bits<'a> {
    /// Packet bytes after the header signature, if any.
    pub(crate) bytes: &'a [u8],

    /// Offset of the next bit.
    pub(crate) at: usize,
}

impl Bits<'_> {
    fn skip(&mut self, count: usize) -> Option<()> {
        self.at = self.at.checked_add(count)?;
        (self.at <= self.bytes.len().checked_mul(8)?).then_some(())
    }

    pub(crate) fn read(&mut self, width: usize) -> Option<usize> {
        let start = self.at;
        self.skip(width)?;
        let mut value = 0;
        for (shift, at) in (start..self.at).enumerate() {
            value |= usize::from((self.bytes[at / 8] >> (at % 8)) & 1) << shift;
        }
        Some(value)
    }

    pub(crate) fn exhausted(&self) -> bool {
        self.at > self.bytes.len().saturating_mul(8)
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
pub struct Modes {
    /// A set bit selects the long block for the corresponding mode.
    long: u64,

    /// Number of available modes.
    count: usize,
}

impl Modes {
    /// Setup packets may span pages. Bound the read and the setup parsing work.
    pub const MAX_BYTES: u64 = 1 << 20;

    /// Walks the packed setup sections in order to reach the mode table.
    #[must_use]
    pub fn read(packet: &[u8], channels: u8) -> Option<Self> {
        Self::parse(packet, channels, None)
    }

    pub(crate) fn parse(
        packet: &[u8],
        channels: u8,
        mut tables: Option<&mut Tables>,
    ) -> Option<Self> {
        if packet.len() as u64 > Self::MAX_BYTES {
            return None;
        }
        let bytes = packet.strip_prefix(b"\x05vorbis")?;
        let mut bits = Bits { bytes, at: 0 };
        let books = bits.count(8)?;
        let mut entry_budget = 1 << 20;
        for _ in 0..books {
            let decoded = tables.as_mut().map(|tables| &mut tables.books);
            codebook(&mut bits, decoded, &mut entry_budget)?;
        }
        for _ in 0..bits.count(6)? {
            bits.expect(16, 0)?;
        }
        let floors = bits.count(6)?;
        for _ in 0..floors {
            let decoded = tables.as_mut().map(|tables| &mut tables.floors);
            floor(&mut bits, books, decoded)?;
        }
        let residues = bits.count(6)?;
        for _ in 0..residues {
            let residue = residue(&mut bits, books)?;
            if let Some(tables) = &mut tables {
                // §8.5: every stage book must support vector lookup.
                for book in residue.stages.iter().flatten().flatten() {
                    if !tables.books[*book].has_lookup() {
                        return None;
                    }
                }
                tables.residues.push(residue);
            }
        }
        let mappings = bits.count(6)?;
        for _ in 0..mappings {
            let mapping = mapping(
                &mut bits,
                usize::from(channels),
                floors,
                residues,
                tables.is_some(),
            )?;
            if let Some(tables) = &mut tables {
                tables.mappings.push(mapping);
            }
        }
        let count = bits.count(6)?;
        let mut long = 0;
        for mode in 0..count {
            long |= (bits.read(1)? as u64) << mode;
            bits.expect(16, 0)?;
            bits.expect(16, 0)?;
            let mapping = bits.index(8, mappings)?;
            if let Some(tables) = &mut tables {
                tables.mode_maps.push(mapping);
            }
        }
        bits.expect(1, 1)?;
        Some(Self { long, count })
    }

    /// The selected block size. Long packets also carry two window flags.
    #[must_use]
    pub fn block(&self, packet: &[u8], short: u32, long: u32) -> Option<u32> {
        let mut bits = Bits {
            bytes: packet,
            at: 0,
        };
        let mode = self.packet_mode(&mut bits)?;
        if self.long & (1 << mode) == 0 {
            Some(short)
        } else {
            bits.skip(2)?;
            Some(long)
        }
    }
    pub(crate) fn packet_mode(&self, bits: &mut Bits<'_>) -> Option<usize> {
        bits.expect(1, 0)?;
        bits.index(ilog(self.count - 1), self.count)
    }

    pub(crate) fn is_long(&self, mode: usize) -> bool {
        self.long & (1 << mode) != 0
    }
}

/// Number of bits in the unsigned representation, including zero bits for zero.
pub(crate) fn ilog(value: usize) -> usize {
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

/// Tables retained only for PCM synthesis.
#[derive(Default)]
pub(crate) struct Tables {
    /// Entropy and vector books.
    pub(crate) books: Vec<Book>,
    /// Spectral envelope configurations.
    pub(crate) floors: Vec<Floor>,
    /// Spectral detail configurations.
    pub(crate) residues: Vec<Residue>,
    /// Channel routing.
    pub(crate) mappings: Vec<Mapping>,
    /// Mapping index per mode.
    pub(crate) mode_maps: Vec<usize>,
}

/// Reads codeword lengths and optional vector lookup.
fn codebook(
    bits: &mut Bits<'_>,
    decoded: Option<&mut Vec<Book>>,
    budget: &mut usize,
) -> Option<()> {
    bits.expect(24, 0x56_43_42)?;
    let dimensions = bits.read(16)?;
    let entries = bits.read(24)?;
    if dimensions == 0 || entries == 0 {
        return None;
    }
    if decoded.is_some() {
        if entries > 65_536 || dimensions > 256 {
            return None;
        }
        *budget = budget.checked_sub(entries)?;
    }
    let mut lengths = decoded.is_some().then(Vec::new);
    codeword_lengths(bits, entries, lengths.as_mut())?;
    let kind = bits.read(4)?;
    let lookup = match kind {
        0 => None,
        1 | 2 => {
            let values = if kind == 1 {
                lookup_values(entries, dimensions)
            } else {
                entries.checked_mul(dimensions)?
            };
            let (minimum, delta) = if decoded.is_some() {
                (
                    float(u32::try_from(bits.read(32)?).ok()?),
                    float(u32::try_from(bits.read(32)?).ok()?),
                )
            } else {
                bits.skip(64)?;
                (0.0, 0.0)
            };
            let width = bits.count(4)?;
            let sequence = bits.read(1)? != 0;
            if decoded.is_some() {
                if values > 1 << 20 || !minimum.is_finite() || !delta.is_finite() {
                    return None;
                }
                let values = (0..values)
                    .map(|_| u16::try_from(bits.read(width)?).ok())
                    .collect::<Option<Vec<_>>>()?;
                Some(Lookup {
                    minimum,
                    delta,
                    sequence,
                    values,
                    indexed: kind == 1,
                })
            } else {
                bits.skip(values.checked_mul(width)?)?;
                None
            }
        }
        _ => return None,
    };
    if let Some(decoded) = decoded {
        decoded.push(Book::new(&lengths?, dimensions, lookup)?);
    }
    Some(())
}

/// Unpacks the Vorbis custom floating point representation.
fn float(word: u32) -> f64 {
    let value = f64::from(word & 0x1f_ffff);
    let exponent = i32::try_from((word >> 21) & 0x3ff).expect("10-bit exponent") - 788;
    let signed = if word & 0x8000_0000 == 0 {
        value
    } else {
        -value
    };
    libm::scalbn(signed, exponent)
}

/// Checks Huffman tree occupancy under Vorbis I §3.2.1 and its single-entry erratum.
fn codeword_lengths(
    bits: &mut Bits<'_>,
    entries: usize,
    mut lengths: Option<&mut Vec<u8>>,
) -> Option<()> {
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
            if let Some(lengths) = &mut lengths {
                lengths.resize(used + count, u8::try_from(length).ok()?);
            }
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
                if let Some(lengths) = &mut lengths {
                    lengths.push(u8::try_from(length).ok()?);
                }
                used += 1;
            } else if let Some(lengths) = &mut lengths {
                lengths.push(0);
            }
        }
    }
    (free == 0 || (used == 1 && free == FULL_TREE / 2)).then_some(())
}

/// Reads a floor configuration. Floor 0 remains available to timing inspection.
fn floor(bits: &mut Bits<'_>, books: usize, decoded: Option<&mut Vec<Floor>>) -> Option<()> {
    match bits.read(16)? {
        0 => {
            bits.skip(8 + 16 + 16 + 6 + 8)?;
            for _ in 0..bits.count(4)? {
                bits.index(8, books)?;
            }
            decoded.is_none().then_some(())
        }
        1 => {
            let mut partitions = [0; 31];
            let partitions = &mut partitions[..bits.read(5)?];
            for class in &mut *partitions {
                *class = bits.read(4)?;
            }
            let mut classes = [Class::default(); 16];
            if let Some(&last) = partitions.iter().max() {
                for class in &mut classes[..=last] {
                    class.dimensions = bits.count(3)?;
                    class.subclasses = bits.read(2)?;
                    if class.subclasses != 0 {
                        class.master = bits.index(8, books)?;
                    }
                    for book in &mut class.books[..1 << class.subclasses] {
                        *book = bits.index(8, books + 1)?.checked_sub(1);
                    }
                }
            }
            let multiplier = bits.count(2)?;
            let range = bits.read(4)?;
            let mut x = decoded.is_some().then(|| alloc::vec![0, 1 << range]);
            for &class in partitions.iter() {
                let dimensions = classes[class].dimensions;
                if let Some(x) = &mut x {
                    for _ in 0..dimensions {
                        let point = bits.read(range)?;
                        if x.contains(&point) || x.len() == 65 {
                            return None;
                        }
                        x.push(point);
                    }
                } else {
                    bits.skip(range * dimensions)?;
                }
            }
            if let Some(decoded) = decoded {
                decoded.push(Floor {
                    multiplier,
                    x: x?,
                    partitions: partitions.to_vec(),
                    classes,
                });
            }
            Some(())
        }
        _ => None,
    }
}

/// Reads a residue configuration and validates its codebook references.
fn residue(bits: &mut Bits<'_>, books: usize) -> Option<Residue> {
    let kind = bits.index(16, 3)?;
    let begin = bits.read(24)?;
    let end = bits.read(24)?;
    let partition = bits.count(24)?;
    let mut cascades = [0; 64];
    let cascades = &mut cascades[..bits.count(6)?];
    let classbook = bits.index(8, books)?;
    for cascade in &mut *cascades {
        let low = bits.read(3)?;
        let high = if bits.read(1)? == 1 { bits.read(5)? } else { 0 };
        *cascade = (high << 3) | low;
    }
    let mut stages = [[None; 8]; 64];
    for (&cascade, stages) in cascades.iter().zip(&mut stages) {
        for (pass, book) in stages.iter_mut().enumerate() {
            if cascade & (1 << pass) != 0 {
                *book = Some(bits.index(8, books)?);
            }
        }
    }
    Some(Residue {
        kind,
        begin,
        end,
        partition,
        classifications: cascades.len(),
        classbook,
        stages,
    })
}

/// Reads mapping 0, including any channel coupling and submap assignments.
fn mapping(
    bits: &mut Bits<'_>,
    channels: usize,
    floors: usize,
    residues: usize,
    retain: bool,
) -> Option<Mapping> {
    bits.expect(16, 0)?;
    let submaps = if bits.read(1)? == 1 {
        bits.count(4)?
    } else {
        1
    };
    let mut result = Mapping::default();
    if bits.read(1)? == 1 {
        let width = ilog(channels.checked_sub(1)?);
        for _ in 0..bits.count(8)? {
            let magnitude = bits.index(width, channels)?;
            let angle = bits.index(width, channels)?;
            if magnitude == angle {
                return None;
            }
            if retain {
                result.coupling.push((magnitude, angle));
            }
        }
    }
    bits.expect(2, 0)?;
    for _ in 0..channels {
        let mux = if submaps > 1 {
            bits.index(4, submaps)?
        } else {
            0
        };
        if retain {
            result.mux.push(mux);
        }
    }
    for _ in 0..submaps {
        bits.skip(8)?;
        let floor = bits.index(8, floors)?;
        let residue = bits.index(8, residues)?;
        if retain {
            result.submaps.push((floor, residue));
        }
    }
    Some(result)
}
