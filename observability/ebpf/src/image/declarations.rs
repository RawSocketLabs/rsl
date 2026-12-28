//! BPF ELF declarations. Keep section-relative addresses until final linking.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;

use btf::Btf;
use object::elf;
use object::read::elf::{FileHeader, SectionHeader};
use object::{Object, ObjectSection, ObjectSymbol, SectionIndex, SectionKind, SymbolKind};

use super::{Elf, Error, Inventory, Layout, Map, MapSection, ProgramSection};

/// Section index and byte offset within that section.
pub(super) type Address = (usize, u32);

/// Object declarations before instruction linking.
#[derive(Default)]
pub(super) struct Parts<'a> {
    /// Public contract.
    pub inventory: Inventory,

    /// Unambiguous section names for BTF records.
    pub sections: BTreeMap<&'a str, usize>,

    /// Defined data symbols, indexed within their containing section.
    pub variables: BTreeMap<(usize, &'a str), (u32, u32)>,

    /// Start address of each explicit map.
    pub maps: BTreeMap<Address, &'a str>,

    /// Global data maps addressed by section and arbitrary byte offset.
    pub data: BTreeMap<usize, &'a str>,

    /// Initialized data images keyed by section name.
    pub initial: BTreeMap<String, Cow<'a, [u8]>>,

    /// Instruction bodies split at ELF function boundaries.
    pub functions: BTreeMap<Address, &'a [u8]>,

    /// Entry symbols and starting addresses.
    pub entries: BTreeMap<&'a str, Address>,

    /// License string for the Linux verifier.
    pub license: Option<CString>,
}

/// Bound table walks before following string references. Count overlapping
/// sections separately so aliasing cannot amplify decoding or allocation.
pub(super) fn limits(elf: &Elf<'_>) -> Result<(), Error> {
    if elf.elf_section_table().len() > 4096 || elf.elf_symbol_table().len() > 65_536 {
        return Err(Error::Limit("section or symbol count"));
    }
    let mut budget = 64u64 << 20;
    let endian = elf.endian();
    let table = elf.elf_section_table();
    let (_, null) = table
        .enumerate()
        .next()
        .ok_or(Error::Invalid("missing section table"))?;
    let names = elf.elf_header().section_strings_index(endian, elf.data())?;
    if null.sh_type(endian) != elf::SHT_NULL
        || null.sh_name(endian) != 0
        || table.section(names)?.sh_type(endian) != elf::SHT_STRTAB
    {
        return Err(Error::Invalid("section zero or section names"));
    }
    let mut symbol_tables = 0;
    for (index, header) in elf.elf_section_table().enumerate().skip(1) {
        budget = budget
            .checked_sub(header.sh_size(endian))
            .ok_or(Error::Limit("section bytes"))?;
        match header.sh_type(endian) {
            elf::SHT_STRTAB => {
                let strings = elf.section_by_index(index)?.data()?;
                if strings.split(|&b| b == 0).any(|s| s.len() > 1024) {
                    return Err(Error::Limit("ELF name length"));
                }
            }
            elf::SHT_SYMTAB => {
                symbol_tables += 1;
                if symbol_tables > 1
                    || header.sh_entsize(endian) != 24
                    || header.sh_size(endian) % 24 != 0
                {
                    return Err(Error::Invalid("symbol table"));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn family(section: &str) -> Result<ProgramSection, Error> {
    // Packet suffixes change the program ABI or attachment direction.
    // In particular, devmap, cpumap and fragment-aware XDP are distinct.
    match section {
        "socket" => return Ok(ProgramSection::SocketFilter),
        "xdp" => return Ok(ProgramSection::Xdp),
        "tcx/ingress" => return Ok(ProgramSection::TcxIngress),
        "tcx/egress" => return Ok(ProgramSection::TcxEgress),
        "cgroup_skb/ingress" => return Ok(ProgramSection::CgroupIngress),
        "cgroup_skb/egress" => return Ok(ProgramSection::CgroupEgress),
        _ => {}
    }
    Ok(match section.split('/').next() {
        Some("fentry") => ProgramSection::FEntry,
        Some("fexit") => ProgramSection::FExit,
        Some("tp_btf") => ProgramSection::BtfTracePoint,
        Some("tracepoint" | "tp") => ProgramSection::TracePoint,
        Some("raw_tracepoint" | "raw_tp") => ProgramSection::RawTracePoint,
        Some("kprobe") => ProgramSection::KProbe,
        Some("kretprobe") => ProgramSection::KRetProbe,
        Some("uprobe") => ProgramSection::UProbe,
        Some("uretprobe") => ProgramSection::URetProbe,
        Some("usdt") => ProgramSection::Usdt,
        Some("perf_event") => ProgramSection::PerfEvent,
        _ => return Err(Error::Unsupported(format!("program section {section}"))),
    })
}

/// Kernel target named by a section such as `kprobe/do_nanosleep`. Only
/// families with a system-wide target have one. A suffix with an offset or
/// another libbpf extension yields `None`, so the host has to choose.
#[cfg(feature = "bindings")]
pub(super) fn target(section: &str) -> Option<&str> {
    use ProgramSection as S;
    let name = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    };
    let (_, target) = section.split_once('/')?;
    let valid = match family(section).ok()? {
        S::TracePoint => target
            .split_once('/')
            .is_some_and(|(category, event)| name(category) && name(event)),
        S::RawTracePoint | S::BtfTracePoint | S::FEntry | S::FExit | S::KProbe | S::KRetProbe => {
            name(target)
        }
        _ => false,
    };
    valid.then_some(target)
}

fn data_kind(name: &str) -> Option<MapSection> {
    match name.strip_prefix('.')?.split('.').next()? {
        "rodata" => Some(MapSection::Rodata),
        "data" => Some(MapSection::Data),
        "bss" => Some(MapSection::Bss),
        _ => None,
    }
}

fn insert_map(inventory: &mut Inventory, name: &str, map: Map) -> Result<(), Error> {
    if name.is_empty() || map.layout.kind == 0 {
        return Err(Error::Invalid("map name or type"));
    }
    if inventory.maps.len() >= 4096 {
        return Err(Error::Limit("map count"));
    }
    if inventory.maps.insert(name.into(), map).is_some() {
        return Err(Error::Ambiguous(name.into()));
    }
    Ok(())
}

/// Parse C-style five-word definitions with optional zero ID and pinning.
fn legacy(bytes: &[u8], little: bool) -> Result<Map, Error> {
    if !matches!(bytes.len(), 20 | 24 | 28) {
        return Err(Error::Invalid("legacy map definition size"));
    }
    let mut words = [0; 7];
    for (word, raw) in words.iter_mut().zip(bytes.chunks_exact(4)) {
        let bytes = raw.try_into().expect("four-byte chunk");
        *word = if little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        };
    }
    let [kind, key_size, value_size, max_entries, flags, id, pin] = words;
    if id != 0 || pin > 1 {
        return Err(Error::Unsupported("map ID or pinning mode".into()));
    }
    Ok(Map {
        layout: Layout {
            kind,
            key_size,
            value_size,
            max_entries,
            flags,
        },
        section: MapSection::Maps,
        types: [0; 2],
        pin_by_name: pin == 1,
    })
}

/// Decode the type-level array lengths and pointer targets used by LLVM.
fn typed(btf: &Btf<'_>, variable: btf::Variable<'_>) -> Result<Map, Error> {
    let definition = variable
        .ty
        .aggregate()
        .ok_or(Error::Invalid("BTF map type"))?;
    if definition.is_union()
        || definition.size_bytes() != variable.size
        || definition.members().len() > 8
    {
        return Err(Error::Invalid("BTF map structure"));
    }
    let mut layout = Layout {
        kind: 0,
        key_size: 0,
        value_size: 0,
        max_entries: 0,
        flags: 0,
    };
    let mut types = [0; 2];
    let mut pin_by_name = false;
    let mut seen = BTreeSet::new();
    for member in definition.members() {
        let member = member?;
        let name = btf.identifier_at(member.name_offset())?;
        let field = match name {
            b"key_size" => &b"key"[..],
            b"value_size" => &b"value"[..],
            _ => name,
        };
        if !seen.insert(field) {
            return Err(Error::Invalid("duplicate BTF map field"));
        }
        let ty = member.ty().pointee()?;
        match name {
            b"key" => {
                layout.key_size = ty.size_bytes()?;
                types[0] = ty.id();
            }
            b"value" => {
                layout.value_size = ty.size_bytes()?;
                types[1] = ty.id();
            }
            b"key_size" => layout.key_size = ty.array()?.1,
            b"value_size" => layout.value_size = ty.array()?.1,
            b"type" => layout.kind = ty.array()?.1,
            b"max_entries" => layout.max_entries = ty.array()?.1,
            b"map_flags" => layout.flags = ty.array()?.1,
            b"pinning" => match ty.array()?.1 {
                0 => {}
                1 => pin_by_name = true,
                _ => return Err(Error::Unsupported("BTF map pinning mode".into())),
            },
            _ => {
                return Err(Error::Unsupported(format!(
                    "BTF map field {}",
                    String::from_utf8_lossy(name)
                )));
            }
        }
    }
    Ok(Map {
        layout,
        section: MapSection::BtfMaps,
        types,
        pin_by_name,
    })
}

fn btf_maps(btf: &Btf<'_>) -> Result<BTreeMap<String, (Map, u32)>, Error> {
    let mut maps = BTreeMap::new();
    for variable in btf.variables_in(".maps")? {
        let var = variable?;
        let name = std::str::from_utf8(btf.identifier_at(var.name_offset)?)
            .map_err(|_| Error::Invalid("BTF map name"))?;
        if maps.len() >= 4096 {
            return Err(Error::Limit("map count"));
        }
        if maps
            .insert(name.to_owned(), (typed(btf, var)?, var.size))
            .is_some()
        {
            return Err(Error::Ambiguous(name.into()));
        }
    }
    Ok(maps)
}

pub(super) fn read<'a>(elf: &Elf<'a>, btf: Option<&Btf<'_>>) -> Result<Parts<'a>, Error> {
    let mut parts = Parts::default();
    let mut code = BTreeMap::new();
    let mut typed = BTreeMap::new();
    for section in elf.sections() {
        let name = section.name()?;
        let id = section.index().0;
        if name.is_empty() {
            return Err(Error::Invalid("unnamed section"));
        }
        if parts.sections.insert(name, id).is_some() {
            return Err(Error::Ambiguous(name.into()));
        }
        if section.address() != 0 {
            return Err(Error::Invalid("nonzero section base"));
        }
        match name {
            "license" | ".license" => {
                let raw = section.data()?;
                if parts.license.is_some() || raw.len() > 128 || raw.len() < 2 {
                    return Err(Error::Invalid("license"));
                }
                parts.license = Some(
                    CString::from_vec_with_nul(raw.to_vec())
                        .map_err(|_| Error::Invalid("license terminator"))?,
                );
            }
            ".maps" => {
                typed = btf_maps(btf.ok_or(Error::Invalid("missing .maps BTF"))?)?;
            }
            "maps" => {}
            _ if section.kind() == SectionKind::Text && section.size() != 0 => {
                let entry = if name == ".text" || name.starts_with(".text.") {
                    None
                } else {
                    Some(family(name)?)
                };
                code.insert(id, entry);
            }
            _ => {
                if let Some(origin) = data_kind(name).filter(|_| section.size() != 0) {
                    if (origin == MapSection::Bss)
                        != (section.kind() == SectionKind::UninitializedData)
                    {
                        return Err(Error::Invalid("data section storage"));
                    }
                    if origin != MapSection::Bss {
                        let bytes = section.data()?;
                        if bytes.len() as u64 != section.size() {
                            return Err(Error::Invalid("data section size"));
                        }
                        parts.initial.insert(name.into(), Cow::Borrowed(bytes));
                    }
                    parts.data.insert(id, name);
                    insert_map(
                        &mut parts.inventory,
                        name,
                        Map {
                            layout: Layout {
                                kind: 2,
                                key_size: 4,
                                value_size: u32::try_from(section.size())
                                    .map_err(|_| Error::Limit("data section bytes"))?,
                                max_entries: 1,
                                flags: if origin == MapSection::Rodata {
                                    1 << 7
                                } else {
                                    0
                                },
                            },
                            section: origin,
                            types: [0; 2],
                            pin_by_name: false,
                        },
                    )?;
                }
            }
        }
    }

    read_symbols(elf, &mut parts, &code, typed)?;
    Ok(parts)
}

fn read_symbols<'a>(
    elf: &Elf<'a>,
    parts: &mut Parts<'a>,
    code: &BTreeMap<usize, Option<ProgramSection>>,
    mut typed: BTreeMap<String, (Map, u32)>,
) -> Result<(), Error> {
    let mut extents = BTreeMap::new();
    for symbol in elf.symbols() {
        let Some(SectionIndex(id)) = symbol.section_index() else {
            continue;
        };
        if !matches!(symbol.kind(), SymbolKind::Data | SymbolKind::Text) {
            continue;
        }
        let section = elf.section_by_index(SectionIndex(id))?;
        let name = symbol.name()?;
        let start = u32::try_from(symbol.address()).map_err(|_| Error::Bounds(name.into()))?;
        let size = u32::try_from(symbol.size()).map_err(|_| Error::Bounds(name.into()))?;
        let end = start
            .checked_add(size)
            .filter(|&end| u64::from(end) <= section.size())
            .ok_or_else(|| Error::Bounds(name.into()))?;
        let address = (id, start);
        let section_name = section.name()?;
        if symbol.kind() == SymbolKind::Data {
            if parts.variables.insert((id, name), (start, size)).is_some() {
                return Err(Error::Ambiguous(name.into()));
            }
            let map = match section_name {
                "maps" => legacy(
                    section
                        .data()?
                        .get(start as usize..end as usize)
                        .ok_or(Error::Invalid("missing map definition"))?,
                    elf.is_little_endian(),
                )?,
                ".maps" => {
                    let (map, width) = typed
                        .remove(name)
                        .ok_or(Error::Invalid("undeclared .maps symbol"))?;
                    if width != size {
                        return Err(Error::Bounds(name.into()));
                    }
                    map
                }
                _ => continue,
            };
            parts.maps.insert(address, name);
            insert_map(&mut parts.inventory, name, map)?;
        } else {
            let entry = code
                .get(&id)
                .ok_or(Error::Invalid("function outside executable section"))?;
            if size == 0 || size % 8 != 0 || start % 8 != 0 {
                return Err(Error::Invalid("function alignment or size"));
            }
            let bytes = section
                .data()?
                .get(start as usize..end as usize)
                .ok_or(Error::Invalid("missing code"))?;
            parts.functions.insert(address, bytes);
            if let Some(kind) = *entry {
                if name.is_empty() || !symbol.is_global() {
                    return Err(Error::Invalid("entry symbol"));
                }
                if parts.entries.len() >= 1024 {
                    return Err(Error::Limit("entry count"));
                }
                if parts.entries.insert(name, address).is_some() {
                    return Err(Error::Ambiguous(name.into()));
                }
                parts.inventory.programs.insert(name.into(), kind);
            }
        }
        if extents.insert(address, end).is_some() {
            return Err(Error::Invalid("duplicate map or function address"));
        }
    }
    if !typed.is_empty() {
        return Err(Error::Invalid("BTF map missing ELF symbol"));
    }
    let mut previous = None;
    for ((id, start), end) in extents {
        if previous.is_some_and(|(section, last)| section == id && start < last) {
            return Err(Error::Invalid("overlapping maps or functions"));
        }
        previous = Some((id, end));
    }
    for &id in code.keys() {
        if !parts.functions.contains_key(&(id, 0)) {
            return Err(Error::Invalid("missing function at start of section"));
        }
    }
    Ok(())
}
