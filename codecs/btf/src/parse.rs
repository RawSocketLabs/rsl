//! Structural validation and the ID directory. No name scans or graph walks here.

use alloc::vec::Vec;

use super::{Btf, Error, MAX_ID, Record, prefix_key};

/// Kinds that the seven bits of a record can tell apart.
const KINDS: usize = 128;

const MAX_BYTES: usize = 32 * 1024 * 1024;

// Linux v7.3 <linux/btf.h>, indexed by kind. Each pair is the fixed payload
// length and the stride per element, excluding the common 12-byte header.
#[rustfmt::skip]
const LAYOUT: [[u8; 2]; 20] = [
    [0, 0], [4, 0], [0, 0], [12, 0], [0, 12], [0, 12], [0, 8], [0, 0],
    [0, 0], [0, 0], [0, 0], [0, 0], [0, 0], [0, 8], [4, 0], [0, 12],
    [0, 0], [4, 0], [0, 0], [0, 12],
];

/// Byte order inferred from the first two bytes, independent of the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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
    /// Borrow a complete standalone BTF v1 section. Use [`Self::parse_split`] for
    /// a kernel module. ELF files are outside this reader.
    ///
    /// Checks the framing, record shapes, string offsets and reference ranges.
    /// Modifier chains and anonymous paths are resolved on demand. This is a
    /// layout reader, not the kernel verifier.
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] for invalid or unsupported input, more than 32 MiB
    /// of input, a string table above 16 MiB, over 1,048,575 non-void records,
    /// or index allocation failure.
    pub fn parse(bytes: &'data [u8]) -> Result<Self, Error> {
        Self::read(bytes, None)
    }

    /// Borrow a split section, which continues the type IDs and strings of
    /// `base`. Linux describes each module this way, on top of `vmlinux`.
    ///
    /// Nothing in the bytes identifies the base. Another kernel's base gives
    /// wrong names and layouts without an error, unless a reference happens to
    /// leave its range.
    ///
    /// ```
    /// use btf::{Btf, Error};
    ///
    /// fn connection_size(vmlinux: &Btf<'_>, conntrack: &[u8]) -> Result<u32, Error> {
    ///     let module = Btf::parse_split(conntrack, vmlinux)?;
    ///     Ok(module.unique_struct("nf_conntrack_net")?.size_bytes())
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::parse`], whose limits apply to both
    /// sections together. A base which is itself split, or has the other byte
    /// order, is unsupported.
    pub fn parse_split(bytes: &'data [u8], base: &'data Btf<'data>) -> Result<Self, Error> {
        if base.base.is_some() {
            return Err(Error::UnsupportedHeader);
        }
        Self::read(bytes, Some(base))
    }

    fn read(bytes: &'data [u8], base: Option<&'data Btf<'data>>) -> Result<Self, Error> {
        if bytes.len() > MAX_BYTES {
            return Err(Error::LimitExceeded);
        }
        let header = bytes.get(..24).ok_or(Error::InvalidHeader)?;
        let order = match header[..2] {
            [0x9f, 0xeb] => Order::Little,
            [0xeb, 0x9f] => Order::Big,
            _ => return Err(Error::InvalidHeader),
        };
        if base.is_some_and(|base| base.order != order) {
            return Err(Error::UnsupportedHeader);
        }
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

        // The input says how to step over the kinds that this reader lacks.
        let mut later: &[u8] = &[];
        if layout.1 != 0 {
            if layout.0 % 4 != 0 || layout.1 % 4 != 0 {
                return Err(Error::InvalidHeader);
            }
            let table = &body[layout.0..layout.0 + layout.1];
            let records = table.chunks_exact(4);
            if records.len() > KINDS
                || records
                    .zip(LAYOUT)
                    .any(|(entry, [base, stride])| entry != [base, stride, 0, 0])
            {
                return Err(Error::UnsupportedHeader);
            }
            later = table.get(LAYOUT.len() * 4..).unwrap_or_default();
        }

        // Name offsets in this profile are limited to 24 bits.
        let earlier = base.map_or(0, |base| base.strings.len());
        if strings.1 > (1 << 24) - earlier {
            return Err(Error::LimitExceeded);
        }
        let strings = &body[strings.0..strings.0 + strings.1];

        // Offset zero is the empty name. A split section finds it in its base.
        if (base.is_none() && strings.first() != Some(&0)) || strings.last() != Some(&0) {
            return Err(Error::InvalidHeader);
        }
        let types = &body[types.0..types.0 + types.1];
        let mut btf = Self {
            types,
            strings,
            order,
            pointer_size: base.and_then(|base| base.pointer_size),
            offsets: Vec::new(),
            names: Vec::new(),
            base,
            object_id: None,
        };
        (btf.offsets, btf.names) = btf.index(earlier + strings.len(), later)?;
        Ok(btf)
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

fn push(index: &mut Vec<u32>, value: u32) -> Result<(), Error> {
    if index.len() == index.capacity() {
        // Grow geometrically, slowing from doubling to 20% after 256 KiB.
        // Keep spare capacity within the same limit as the type IDs.
        let len = index.len();
        let growth = if len < 65_536 { len.max(4) } else { len / 5 };
        index
            .try_reserve_exact(growth.min(MAX_ID as usize - len))
            .map_err(|_| Error::Allocation)?;
    }
    index.push(value);
    Ok(())
}

impl Btf<'_> {
    /// Check every record and list the positions and named definitions.
    /// `later` is the part of the input's layout table behind [`LAYOUT`].
    fn index(&self, strings_len: usize, later: &[u8]) -> Result<(Vec<u32>, Vec<u32>), Error> {
        let mut offsets = Vec::new();
        let mut names = Vec::new();
        let mut refs = References::default();
        let mut offset = 0;
        let mut count = self.first();
        while (offset as usize) < self.types.len() {
            if count == MAX_ID {
                return Err(Error::LimitExceeded);
            }
            count += 1;
            let record = self.at(offset);
            if record.bytes.len() < 12 {
                return Err(Error::InvalidRecord(count));
            }
            let len = record.validate(count, strings_len, later, &mut refs)?;
            push(&mut offsets, offset)?;
            if matches!(record.kind(), 4 | 6 | 19) && record.name_offset() != 0 {
                let name = self.suffix(record.name_offset());
                let key = prefix_key(name.expect("validated name offset"));
                push(&mut names, key | count)?;
            }

            // validate bounded the entire record by the remaining input (<= 32 MiB).
            offset += len;
        }
        if refs.highest > count {
            return Err(Error::InvalidReference {
                id: refs.source,
                target: refs.highest,
            });
        }
        names.sort_unstable();
        Ok((offsets, names))
    }
}

impl Record<'_> {
    #[inline]
    fn validate(
        self,
        id: u32,
        strings_len: usize,
        later: &[u8],
        refs: &mut References,
    ) -> Result<u32, Error> {
        let kind = self.kind();
        let count = self.count();
        let Some(&[base, stride]) = LAYOUT.get(usize::from(kind)).filter(|_| kind != 0) else {
            return self.skip(id, strings_len, later);
        };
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
            2 | 8..=11 | 18 => refs.add(id, size),
            3 => {
                refs.required(id, word(payload))?;
                refs.required(id, word(&payload[4..]))?;
            }
            4 | 5 => {
                let mut previous = 0;
                for entry in payload.chunks_exact(12) {
                    if word(entry) as usize >= strings_len {
                        return Err(Error::InvalidRecord(id));
                    }
                    refs.required(id, word(&entry[4..]))?;
                    let (bits, width) = self.position(entry);
                    if bits < previous
                        || (kind == 5 && bits != 0)
                        || u64::from(bits) + u64::from(width) > u64::from(size) * 8
                    {
                        return Err(Error::InvalidRecord(id));
                    }
                    previous = bits;
                }
            }
            6 | 19 => {
                if !matches!(size, 1 | 2 | 4 | 8)
                    || payload
                        .chunks_exact(usize::from(stride))
                        .any(|entry| word(entry) as usize >= strings_len)
                {
                    return Err(Error::InvalidRecord(id));
                }
            }
            12 | 14 | 17 => refs.required(id, size)?,
            13 => {
                refs.add(id, size);
                for entry in payload.chunks_exact(8) {
                    if word(entry) as usize >= strings_len {
                        return Err(Error::InvalidRecord(id));
                    }
                    refs.add(id, word(&entry[4..]));
                }
            }
            15 => {
                for entry in payload.chunks_exact(12) {
                    refs.required(id, word(entry))?;
                }
            }
            _ => {}
        }
        Ok(len)
    }

    /// Length of a record whose kind only the input's layout table describes.
    /// Its payload is not checked, since it may hold anything.
    #[cold]
    fn skip(self, id: u32, strings_len: usize, later: &[u8]) -> Result<u32, Error> {
        let kind = self.kind();
        let &[base, stride, ..] = usize::from(kind)
            .checked_sub(LAYOUT.len())
            .and_then(|at| later.chunks_exact(4).nth(at))
            .ok_or(Error::UnsupportedKind { id, kind })?
        else {
            return Err(Error::UnsupportedKind { id, kind });
        };

        // A 24-bit count and strides of one byte cannot overflow a u32.
        let len = 12 + u32::from(base) + self.count() * u32::from(stride);
        if len % 4 != 0
            || self.bytes.len() < len as usize
            || self.name_offset() as usize >= strings_len
        {
            return Err(Error::InvalidRecord(id));
        }
        Ok(len)
    }
}
