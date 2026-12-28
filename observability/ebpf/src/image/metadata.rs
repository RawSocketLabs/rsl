//! Turn LLVM DATASEC and function records into kernel-facing metadata.
//! The caller has already required the host's byte order.

use std::collections::BTreeMap;

use btf::{Btf, Kind};
use object::{Object, ObjectSection, SectionIndex};

use super::declarations::{Address, Parts};
use super::relocate;
use super::{Elf, Error};

/// Type data for map creation, callbacks and function prototypes.
#[derive(Default)]
pub(super) struct Metadata {
    /// Copy with relocated variable offsets and section lengths.
    pub bytes: Option<Vec<u8>>,

    /// Local BTF type ID for each function's first instruction.
    pub functions: BTreeMap<Address, u32>,

    /// Instruction patches at original section offsets, before code sharing.
    pub core: relocate::Patches,
}

pub(super) fn word(bytes: &[u8], offset: usize) -> Result<u32, Error> {
    bytes
        .get(offset..)
        .and_then(|rest| rest.first_chunk::<4>())
        .map(|&b| u32::from_ne_bytes(b))
        .ok_or(Error::Invalid("short BTF metadata"))
}

pub(super) fn identifier<'a>(btf: &'a Btf<'_>, offset: u32) -> Result<&'a str, Error> {
    std::str::from_utf8(btf.identifier_at(offset)?).map_err(|_| Error::Invalid("BTF identifier"))
}

/// Whether Linux accepts these bytes as the name of a type or function.
fn is_c_identifier(name: &[u8]) -> bool {
    name.iter()
        .enumerate()
        .all(|(i, b)| *b == b'_' || b.is_ascii_alphabetic() || (i != 0 && b.is_ascii_digit()))
}

/// LLVM uses Rust type names such as `HashMap<8, 8>` as struct tags.
/// Linux accepts unnamed aggregates but rejects these as C identifiers.
/// Clear only the tag's name word. Other records may share its string.
fn normalize_tags(bytes: &mut [u8], btf: &Btf<'_>, base: usize) -> Result<(), Error> {
    for ty in btf.aggregates().filter(|ty| ty.name_offset() != 0) {
        let accepted = match btf.identifier_at(ty.name_offset()) {
            Err(btf::Error::LimitExceeded) => false,
            name => is_c_identifier(name?),
        };
        if !accepted {
            let at = base + ty.type_offset() as usize;
            bytes[at..at + 4].fill(0);
        }
    }
    Ok(())
}

/// Names added behind the string table of a copy. Each is stored once.
struct Names<'a> {
    /// The whole BTF section, which must end with its strings.
    bytes: &'a mut Vec<u8>,

    /// Offset of each added name in the string table.
    added: BTreeMap<String, u32>,
}

impl Names<'_> {
    /// Point the name word at this position to `name`.
    fn set(&mut self, at: usize, name: String) -> Result<(), Error> {
        let offset = if let Some(&offset) = self.added.get(&name) {
            offset
        } else {
            let offset = word(self.bytes, 20)?;
            let start = word(self.bytes, 4)? as usize + word(self.bytes, 16)? as usize;
            if start + offset as usize != self.bytes.len() {
                return Err(Error::Unsupported("non-final BTF string table".into()));
            }
            let len = offset as usize + name.len() + 1;
            if len > 1 << 24 {
                return Err(Error::Limit("BTF string bytes"));
            }
            let len = u32::try_from(len).map_err(|_| Error::Limit("BTF string bytes"))?;
            self.bytes.extend_from_slice(name.as_bytes());
            self.bytes.push(0);
            self.bytes[20..24].copy_from_slice(&len.to_ne_bytes());
            self.added.insert(name, offset);
            offset
        };
        self.bytes[at..at + 4].copy_from_slice(&offset.to_ne_bytes());
        Ok(())
    }
}

/// LLVM may omit argument names. Linux requires them on definitions.
/// Reuse one generated string per argument position across prototypes.
fn name_parameters(names: &mut Names<'_>, btf: &Btf<'_>, base: usize) -> Result<(), Error> {
    for param in btf
        .parameters()
        .filter(|p| p.name_offset == 0 && p.type_id != 0)
    {
        let at = base + param.type_offset as usize;
        names.set(at, format!("arg{}", param.index))?;
    }
    Ok(())
}

/// LLVM names a generic function `turn<F>`, which Linux refuses. Unlike a
/// struct tag, the name of a function cannot be left out, so put `_` for each
/// refused byte. Names of 128 bytes or more are refused before Linux 6.6.
fn normalize_functions(names: &mut Names<'_>, btf: &Btf<'_>, base: usize) -> Result<(), Error> {
    for function in btf.definitions().filter(|d| d.kind() == Kind::Function) {
        let name = match btf.identifier_at(function.name_offset()) {
            Err(btf::Error::LimitExceeded) => b"long_name",
            name => name?,
        };
        if is_c_identifier(name) && name.len() < 128 {
            continue;
        }
        let readable = name.iter().take(120).map(|&b| match b {
            b if b.is_ascii_alphanumeric() => char::from(b),
            _ => '_',
        });
        // The prefix keeps a leading digit away from the start.
        let name = std::iter::once('_').chain(readable).collect();
        names.set(base + function.type_offset() as usize, name)?;
    }
    Ok(())
}

pub(super) fn prepare(
    elf: &Elf<'_>,
    types: Option<&Btf<'_>>,
    parts: &Parts<'_>,
    target: Option<&Btf<'_>>,
) -> Result<Metadata, Error> {
    let section = |name: &str| {
        parts
            .sections
            .get(name)
            .map(|&id| elf.section_by_index(SectionIndex(id)))
            .transpose()
    };
    let ext = section(".BTF.ext")?;
    let Some(btf) = types else {
        if ext.is_some() {
            return Err(Error::Invalid(".BTF.ext without .BTF"));
        }
        return Ok(Metadata::default());
    };
    let mut bytes = section(".BTF")?
        .ok_or(Error::Invalid("missing .BTF"))?
        .data()?
        .to_vec();
    let base = word(&bytes, 4)? as usize + word(&bytes, 8)? as usize;
    normalize_tags(&mut bytes, btf, base)?;
    let mut names = Names {
        bytes: &mut bytes,
        added: BTreeMap::new(),
    };
    name_parameters(&mut names, btf, base)?;
    normalize_functions(&mut names, btf, base)?;
    for section in btf.data_sections() {
        let name = identifier(btf, section.name_offset())?;
        let &id = parts
            .sections
            .get(name)
            .ok_or_else(|| Error::Unsupported(format!("external BTF section {name}")))?;
        let size = u32::try_from(elf.section_by_index(SectionIndex(id))?.size())
            .map_err(|_| Error::Limit("section size"))?;

        // The BTF reader has checked the bounds of this header and all
        // its 12-byte entries. Offsets always refer to the original bytes.
        let start = base + section.type_offset() as usize;
        bytes[start + 8..start + 12].copy_from_slice(&size.to_ne_bytes());
        let mut records = Vec::with_capacity(section.variables().len());
        for (i, var) in section.variables().enumerate() {
            let var = var?;
            let symbol = identifier(btf, var.name_offset)?;
            let &(offset, width) = parts
                .variables
                .get(&(id, symbol))
                .ok_or(Error::Invalid("missing DATASEC variable"))?;
            if var.size != width || width == 0 {
                return Err(Error::Bounds(symbol.into()));
            }
            let ty = word(&bytes, start + 12 + i * 12)?;
            records.push((offset, width, ty));
        }
        records.sort_unstable();
        let mut previous = 0;
        for (i, (offset, width, ty)) in records.into_iter().enumerate() {
            if offset < previous {
                return Err(Error::Invalid("overlapping DATASEC variables"));
            }
            previous = offset + width;
            let at = start + 12 + i * 12;
            bytes[at..at + 4].copy_from_slice(&ty.to_ne_bytes());
            bytes[at + 4..at + 8].copy_from_slice(&offset.to_ne_bytes());
            bytes[at + 8..at + 12].copy_from_slice(&width.to_ne_bytes());
        }
    }
    let mut metadata = Metadata {
        bytes: Some(bytes),
        ..Metadata::default()
    };
    if let Some(ext) = ext {
        extension(ext.data()?, btf, parts, target, &mut metadata)?;
    }
    Ok(metadata)
}

fn extension(
    bytes: &[u8],
    btf: &Btf<'_>,
    parts: &Parts<'_>,
    target: Option<&Btf<'_>>,
    metadata: &mut Metadata,
) -> Result<(), Error> {
    let header = word(bytes, 4)? as usize;
    if bytes[..2] != 0xeb9fu16.to_ne_bytes() || bytes[2..4] != [1, 0] || !matches!(header, 24 | 32)
    {
        return Err(Error::Invalid(".BTF.ext header"));
    }
    if header == 32 && word(bytes, 28)? != 0 && target.is_none() {
        return Err(Error::Unsupported(
            "CO-RE relocations require target BTF".into(),
        ));
    }
    let data = bytes.get(header..).ok_or(Error::Invalid(".BTF.ext size"))?;
    let region = |at| {
        let start = word(bytes, at)? as usize;
        let len = word(bytes, at + 4)? as usize;
        data.get(start..)
            .and_then(|rest| rest.get(..len))
            .ok_or(Error::Invalid(".BTF.ext bounds"))
    };
    let lines = region(16)?; // Line information is optional for verification.
    let mut entries = region(8)?;
    if header == 32 && word(bytes, 28)? != 0 {
        let core = region(24)?;
        let start = word(bytes, 24)?;
        let end = start
            .checked_add(word(bytes, 28)?)
            .ok_or(Error::Invalid(".BTF.ext length"))?;
        for (at, other) in [(8, entries), (16, lines)] {
            let offset = word(bytes, at)?;
            if !other.is_empty()
                && offset < end
                && start < offset.saturating_add(word(bytes, at + 4)?)
            {
                return Err(Error::Invalid("overlapping CO-RE metadata"));
            }
        }
        metadata.core = relocate::resolve(
            core,
            btf,
            target.ok_or(Error::Invalid("missing target BTF"))?,
            parts,
        )?;
    }
    if entries.is_empty() {
        return Ok(());
    }
    if word(entries, 0)? != 8 {
        return Err(Error::Unsupported("function info width".into()));
    }
    entries = &entries[4..];
    while !entries.is_empty() {
        let name = identifier(btf, word(entries, 0)?)?;
        let count = word(entries, 4)?;
        let &id = parts
            .sections
            .get(name)
            .ok_or(Error::Invalid("function info section"))?;
        entries = &entries[8..];
        for _ in 0..count {
            let address = (id, word(entries, 0)?);
            let ty = word(entries, 4)?;
            if !parts.functions.contains_key(&address)
                || ty == 0
                || ty as usize > btf.type_count()
                || metadata.functions.insert(address, ty).is_some()
            {
                return Err(Error::Invalid("function info address or type ID"));
            }
            entries = &entries[8..];
        }
    }
    Ok(())
}
