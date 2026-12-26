//! Structural validation and the ID directory. No name scans or graph walks here.

use alloc::vec::Vec;

use super::{Btf, Error, Record};

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_ID: u32 = 0x000f_ffff;

// Linux v7.3 <linux/btf.h>, indexed by kind. Each pair is the fixed payload
// length and the stride per element, excluding the common 12-byte header.
#[rustfmt::skip]
const LAYOUT: [[u8; 2]; 20] = [
    [0, 0], [4, 0], [0, 0], [12, 0], [0, 12], [0, 12], [0, 8], [0, 0],
    [0, 0], [0, 0], [0, 0], [0, 0], [0, 0], [0, 8], [4, 0], [0, 12],
    [0, 0], [4, 0], [0, 0], [0, 12],
];

/// Byte order inferred from the first two bytes, independent of the host.
#[derive(Clone, Copy)]
pub(super) enum Order {
    /// Least significant byte first.
    Little,

    /// Most significant byte first.
    Big,
}

impl Order {
    /// Read a word within an already bounded header or payload.
    #[inline]
    pub(super) fn word(self, bytes: &[u8]) -> u32 {
        let bytes = bytes[..4].try_into().expect("four-byte word");
        match self {
            Self::Little => u32::from_le_bytes(bytes),
            Self::Big => u32::from_be_bytes(bytes),
        }
    }
}

impl<'data> Btf<'data> {
    /// Borrow a complete standalone BTF v1 section. No ELF or split BTF handling.
    ///
    /// Checks the framing, record shapes, string offsets and reference ranges.
    /// Modifier chains and anonymous paths are resolved on demand. This is a
    /// layout reader, not the kernel verifier.
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] for invalid or unsupported input, more than 16 MiB
    /// of input or 1,048,575 non-void records, or index allocation failure.
    pub fn parse(bytes: &'data [u8]) -> Result<Self, Error> {
        if bytes.len() > MAX_BYTES {
            return Err(Error::LimitExceeded);
        }
        let header = bytes.get(..24).ok_or(Error::InvalidHeader)?;
        let order = match header[..2] {
            [0x9f, 0xeb] => Order::Little,
            [0xeb, 0x9f] => Order::Big,
            _ => return Err(Error::InvalidHeader),
        };
        let header_len = order.word(&header[4..]) as usize;
        if header[2..4] != [1, 0] || !matches!(header_len, 24 | 32) {
            return Err(Error::UnsupportedHeader);
        }
        let body = bytes.get(header_len..).ok_or(Error::InvalidHeader)?;
        let section = |at: usize| {
            (
                order.word(&bytes[at..]) as usize,
                order.word(&bytes[at + 4..]) as usize,
            )
        };
        let types = section(8);
        let strings = section(16);
        let layout = if header_len == 32 {
            section(24)
        } else {
            (0, 0)
        };
        let mut spans = [types, strings, layout];
        spans.sort_unstable();
        let mut end = 0;
        for (start, len) in spans {
            if len != 0 {
                if start != end || len > body.len() - end {
                    return Err(Error::InvalidHeader);
                }
                end += len;
            }
        }
        if end != body.len()
            || types.1 == 0
            || types.0 % 4 != 0
            || (header_len == 24 && strings.0 < types.0)
            || strings.1 == 0
        {
            return Err(Error::InvalidHeader);
        }
        if layout.1 != 0 {
            if layout.0 % 4 != 0 || layout.1 % 4 != 0 {
                return Err(Error::InvalidHeader);
            }
            let records = body[layout.0..layout.0 + layout.1].chunks_exact(4);
            if records.len() > LAYOUT.len()
                || records
                    .zip(LAYOUT)
                    .any(|(entry, [base, stride])| entry != [base, stride, 0, 0])
            {
                return Err(Error::UnsupportedHeader);
            }
        }
        let strings = &body[strings.0..strings.0 + strings.1];
        if strings.first() != Some(&0) || strings.last() != Some(&0) {
            return Err(Error::InvalidHeader);
        }
        let types = &body[types.0..types.0 + types.1];
        let offsets = index(types, strings.len(), order)?;
        Ok(Self {
            types,
            strings,
            order,
            offsets,
        })
    }
}

/// Highest reference encountered. A dense ID space makes this sufficient
/// to check forward references after the last record without a second pass.
#[derive(Default)]
struct References {
    /// Type that contains the highest reference.
    source: u32,

    /// Highest referenced ID, including references from variable-length data.
    highest: u32,
}

impl References {
    fn add(&mut self, id: u32, target: u32) {
        if target > self.highest {
            self.highest = target;
            self.source = id;
        }
    }

    fn required(&mut self, id: u32, target: u32) -> Result<(), Error> {
        if target == 0 {
            return Err(Error::InvalidReference { id, target });
        }
        self.add(id, target);
        Ok(())
    }
}

fn index(types: &[u8], strings_len: usize, order: Order) -> Result<Vec<u32>, Error> {
    let mut offsets = Vec::new();
    let mut refs = References::default();
    let mut offset = 0;
    let mut count = 0;
    while (offset as usize) < types.len() {
        if count == MAX_ID {
            return Err(Error::LimitExceeded);
        }
        count += 1;
        let rest = &types[offset as usize..];
        if rest.len() < 12 {
            return Err(Error::InvalidRecord(count));
        }
        let record = Record { bytes: rest, order };
        let len = record.validate(count, strings_len, &mut refs)?;
        if offsets.len() == offsets.capacity() {
            offsets.try_reserve(1).map_err(|_| Error::Allocation)?;
        }
        offsets.push(offset);

        // validate bounded the entire record by the remaining input (<= 16 MiB).
        offset += len;
    }
    if refs.highest > count {
        return Err(Error::InvalidReference {
            id: refs.source,
            target: refs.highest,
        });
    }
    Ok(offsets)
}

impl Record<'_> {
    fn validate(self, id: u32, strings_len: usize, refs: &mut References) -> Result<u32, Error> {
        let kind = self.kind();
        let count = self.count();
        let [base, stride] = *LAYOUT
            .get(usize::from(kind))
            .filter(|_| kind != 0)
            .ok_or(Error::UnsupportedKind { id, kind })?;
        if (self.flag() && !matches!(kind, 4..=7 | 17..=19))
            || (stride == 0 && count > if kind == 12 { 2 } else { 0 })
            || self.name_offset() as usize >= strings_len
        {
            return Err(Error::InvalidRecord(id));
        }

        // A 24-bit count and a maximum stride of 12 cannot overflow a u32.
        let len = 12 + u32::from(base) + count * u32::from(stride);
        let payload = self
            .bytes
            .get(12..len as usize)
            .ok_or(Error::InvalidRecord(id))?;
        let word = |b: &[u8]| self.order.word(b);
        let size = self.size_or_type();
        match kind {
            1 => {
                let int = word(payload);
                let bits = int & 0xff;
                let start = (int >> 16) & 0xff;
                if int & 0xf000_ff00 != 0
                    || !matches!(int >> 24, 0 | 1 | 2 | 4)
                    || bits == 0
                    || start + bits > 128
                    || (start + bits).div_ceil(8) > size
                {
                    return Err(Error::InvalidRecord(id));
                }
            }
            2 | 8..=11 | 13 | 18 => refs.add(id, size),
            3 => {
                refs.required(id, word(payload))?;
                refs.required(id, word(&payload[4..]))?;
            }
            6 | 19 if !matches!(size, 1 | 2 | 4 | 8) => return Err(Error::InvalidRecord(id)),
            12 | 14 | 17 => refs.required(id, size)?,
            _ => {}
        }
        if stride != 0 {
            for entry in payload.chunks_exact(usize::from(stride)) {
                let first = word(entry);
                if kind == 15 {
                    refs.required(id, first)?;
                    continue;
                }
                if first as usize >= strings_len {
                    return Err(Error::InvalidRecord(id));
                }
                if matches!(kind, 4 | 5) {
                    refs.required(id, word(&entry[4..]))?;
                    let (bits, width) = self.position(entry);
                    if u64::from(bits) + u64::from(width) > u64::from(size) * 8 {
                        return Err(Error::InvalidRecord(id));
                    }
                } else if kind == 13 {
                    refs.add(id, word(&entry[4..]));
                }
            }
        }
        Ok(len)
    }
}
