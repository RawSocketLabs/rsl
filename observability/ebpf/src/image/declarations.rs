//! BPF ELF declarations. Keep section-relative addresses until final linking.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;

use btf::{Btf, EnumValue};
use object::elf;
use object::read::elf::{FileHeader, SectionHeader};
use object::{Object, ObjectSection, ObjectSymbol, SectionIndex, SectionKind, SymbolKind};

#[cfg(feature = "bindings")]
use super::Place;
use super::{
    Elf, Entry, Error, Inner, Inventory, Layout, Map, MapSection, ProgramSection, Structure,
};
use crate::arena::ARENA;
use crate::fields::{self, Fields};
use crate::maps::record;
use crate::structure;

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

    /// Maps whose keys and values Linux accepts only with type information,
    /// which their declarations leave to the loader.
    pub undescribed: Vec<&'a str>,

    /// The map with the bytes of each data section, and how many there are.
    pub data: BTreeMap<usize, (&'a str, u32)>,

    /// Jump tables by address. Each value is a byte offset in the section
    /// of the function that jumps.
    pub tables: BTreeMap<Address, &'a [u8]>,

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

fn family(section: &str) -> Result<Entry, Error> {
    Entry::parse(section).ok_or_else(|| Error::Unsupported(format!("program section {section}")))
}

/// Kernel target named by a section such as `kprobe/do_nanosleep`. Only
/// families with a system-wide target have one. A suffix with an offset or
/// another libbpf extension yields `None`, so the host has to choose.
#[cfg(feature = "bindings")]
pub(super) fn target(section: &str) -> Option<&str> {
    let name = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    };
    let (_, target) = section.split_once('/')?;
    let valid = match family(section).ok()?.section.place() {
        Place::TracePoint => target
            .split_once('/')
            .is_some_and(|(category, event)| name(category) && name(event)),
        Place::RawTracePoint
        | Place::TypedTracePoint
        | Place::Function
        | Place::SecurityHook
        | Place::CgroupSecurityHook
        | Place::Iterator
        | Place::Functions
        | Place::Extension
        | Place::KernelProbes
        | Place::KernelProbe => name(target),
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

fn insert_map(inventory: &mut Inventory, name: &str, map: &Map) -> Result<(), Error> {
    if name.is_empty() || map.layout.kind == 0 {
        return Err(Error::Invalid("map name or type"));
    }
    if inventory.maps.len() >= 4096 {
        return Err(Error::Limit("map count"));
    }
    if inventory.maps.insert(name.into(), *map).is_some() {
        return Err(Error::Ambiguous(name.into()));
    }
    Ok(())
}

/// Parse C-style five-word definitions with optional zero ID and pinning, or
/// the longer form of [`record`]. The second result asks for type information.
fn definition(bytes: &[u8], little: bool) -> Result<(Map, bool), Error> {
    if bytes.len() < record::PLAIN || bytes.len() % 4 != 0 {
        return Err(Error::Invalid("map definition size"));
    }
    let word = |index: usize| {
        let bytes = bytes
            .get(index * 4..)
            .and_then(|rest| rest.first_chunk())
            .copied()
            .unwrap_or_default();
        if little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        }
    };
    let mut map = Map::new(
        Layout {
            kind: word(0),
            key_size: word(1),
            value_size: word(2),
            max_entries: word(3),
            flags: word(4),
        },
        MapSection::Maps,
    );
    if word(record::MARK_WORD) != record::MARK {
        if bytes.len() > 28 {
            return Err(Error::Invalid("legacy map definition size"));
        }
        if word(5) != 0 || word(6) > 1 {
            return Err(Error::Unsupported("map ID or pinning mode".into()));
        }
        map.pin_by_name = word(6) == 1;
        return Ok((map, false));
    }
    let Some(inner) = bytes.get(record::EXTENDED..) else {
        return Err(Error::Invalid("extended map definition size"));
    };
    map.extra = u64::from(word(6)) | u64::from(word(7)) << 32;
    let described = match word(8) {
        0 => false,
        record::BYTES => true,
        _ => return Err(Error::Unsupported("map types".into())),
    };
    // Only one level is possible. Look at the size first, so that a hostile
    // object cannot choose how deep this function calls itself.
    if inner.len() > record::EXTENDED {
        return Err(Error::Invalid("map inside a map"));
    }
    if !inner.is_empty() {
        let (inner, undescribed) = definition(inner, little)?;
        if undescribed || inner.inner.is_some() || inner.layout.kind == 0 || inner.pin_by_name {
            return Err(Error::Invalid("map inside a map"));
        }
        map.inner = Some(Inner {
            layout: inner.layout,
            types: inner.types,
            extra: inner.extra,
            numa_node: inner.numa_node,
            fields: Fields::NONE,
        });
    }
    Ok((map, described))
}

/// Decode the type-level array lengths and pointer targets used by LLVM.
fn typed(btf: &Btf<'_>, variable: btf::Variable<'_>) -> Result<Map, Error> {
    let definition = variable
        .ty
        .aggregate()
        .ok_or(Error::Invalid("BTF map type"))?;
    if definition.size_bytes() != variable.size {
        return Err(Error::Invalid("BTF map structure"));
    }
    typed_fields(btf, definition, true)
}

/// A number that a C declaration keeps in the type of a member: the length of
/// an array behind a pointer, or the only constant of an enum, which has room
/// for 64 bits.
fn number(ty: btf::Type<'_>) -> Result<u64, Error> {
    let Some(constants) = ty.enumeration() else {
        return Ok(ty.pointee()?.array()?.1.into());
    };
    let mut values = constants.values().map(btf::Enumerator::value);
    let number = match (values.next(), values.next()) {
        (Some(EnumValue::Unsigned(number)), None) => Some(number),
        (Some(EnumValue::Signed(number)), None) => u64::try_from(number).ok(),
        _ => None,
    };
    number.ok_or(Error::Invalid("number in a BTF map"))
}

/// A [`number`] of 32 bits.
fn small(ty: btf::Type<'_>) -> Result<u32, Error> {
    u32::try_from(number(ty)?).map_err(|_| Error::Invalid("number in a BTF map"))
}

/// Decode one structure of a `.maps` variable. Only the `outer` one can
/// describe the maps inside it.
fn typed_fields(btf: &Btf<'_>, definition: btf::Aggregate<'_>, outer: bool) -> Result<Map, Error> {
    if definition.is_union() || definition.members().len() > 9 {
        return Err(Error::Invalid("BTF map structure"));
    }
    let mut map = Map::new(
        Layout {
            kind: 0,
            key_size: 0,
            value_size: 0,
            max_entries: 0,
            flags: 0,
        },
        MapSection::BtfMaps,
    );
    let layout = &mut map.layout;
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
        if name == b"values" && outer {
            let value = member.ty().array()?.0.pointee()?;
            let definition = value
                .aggregate()
                .ok_or_else(|| Error::Unsupported("BTF map values".into()))?;
            let inner = typed_fields(btf, definition, false)?;
            if inner.layout.kind == 0 || inner.pin_by_name {
                return Err(Error::Invalid("map inside a map"));
            }
            map.inner = Some(Inner {
                layout: inner.layout,
                types: inner.types,
                extra: inner.extra,
                numa_node: inner.numa_node,
                fields: Fields::NONE,
            });
            continue;
        }
        let ty = member.ty();
        match name {
            b"key" => {
                layout.key_size = ty.pointee()?.size_bytes()?;
                map.types[0] = ty.pointee()?.id();
            }
            b"value" => {
                layout.value_size = ty.pointee()?.size_bytes()?;
                map.types[1] = ty.pointee()?.id();
            }
            b"key_size" => layout.key_size = small(ty)?,
            b"value_size" => layout.value_size = small(ty)?,
            b"type" => layout.kind = small(ty)?,
            b"max_entries" => layout.max_entries = small(ty)?,
            b"map_flags" => layout.flags = small(ty)?,
            b"numa_node" => map.numa_node = small(ty)?,
            b"map_extra" => map.extra = number(ty)?,
            b"pinning" => match small(ty)? {
                0 => {}
                1 => map.pin_by_name = true,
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
    Ok(map)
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

fn insert_structure(inventory: &mut Inventory, name: &str, bytes: &[u8]) -> Result<(), Error> {
    if name.is_empty() {
        return Err(Error::Invalid("name of a structure of callbacks"));
    }

    if inventory.structures.len() >= 256 || bytes.len() > 64 << 10 {
        return Err(Error::Limit("structures of callbacks"));
    }
    let structure = Structure::parse(bytes)?;
    if inventory
        .structures
        .insert(name.into(), structure)
        .is_some()
    {
        return Err(Error::Ambiguous(name.into()));
    }
    Ok(())
}

/// Note the timers and locks of a map. Those of a map of maps are in the
/// values of the maps inside it.
fn set_fields(
    inventory: &mut Inventory,
    symbol: &str,
    bytes: &[u8],
    little: bool,
) -> Result<(), Error> {
    let map = symbol
        .strip_prefix(fields::PREFIX)
        .and_then(|name| inventory.maps.get_mut(name))
        .filter(|map| map.section == MapSection::Maps)
        .ok_or(Error::Invalid("fields without a map"))?;
    let (layout, place) = match &mut map.inner {
        Some(inner) => (inner.layout, &mut inner.fields),
        None => (map.layout, &mut map.fields),
    };
    let decode = if little {
        u32::from_le_bytes
    } else {
        u32::from_be_bytes
    };
    let words = bytes.chunks(4).map(|word| word.try_into().map(decode));
    let words = words.collect::<Result<Vec<_>, _>>();
    *place = words
        .ok()
        .and_then(|words| Fields::parse(&words, layout.value_size))
        .filter(|fields| fields.fit(layout.kind))
        .ok_or(Error::Invalid("map fields"))?;
    Ok(())
}

/// Every function of a structure has to be a program of the right family.
fn check_structures(inventory: &Inventory) -> Result<(), Error> {
    for (name, structure) in &inventory.structures {
        for function in structure.functions() {
            let entry = inventory.programs.get(function);
            if entry.is_none_or(|entry| entry.section != ProgramSection::StructOps) {
                return Err(Error::Unsupported(format!(
                    "function {function} of {name}, which is no struct_ops program"
                )));
            }
        }
    }
    Ok(())
}

pub(super) fn read<'a>(elf: &Elf<'a>, btf: Option<&Btf<'_>>) -> Result<Parts<'a>, Error> {
    let mut parts = Parts::default();
    let mut code = BTreeMap::new();
    let mut typed = BTreeMap::new();
    let mut shared = None;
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
            ARENA_DATA if section.size() != 0 => {
                let size = u32::try_from(section.size())
                    .map_err(|_| Error::Limit("data section bytes"))?;
                let bytes = section.data()?;
                if bytes.len() as u64 != section.size() {
                    return Err(Error::Invalid("data section size"));
                }
                shared = Some((id, size, bytes));
            }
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
                    let size = u32::try_from(section.size())
                        .map_err(|_| Error::Limit("data section bytes"))?;
                    parts.data.insert(id, (name, size));
                    insert_map(
                        &mut parts.inventory,
                        name,
                        &Map::new(
                            Layout {
                                kind: 2,
                                key_size: 4,
                                value_size: size,
                                max_entries: 1,
                                flags: if origin == MapSection::Rodata {
                                    1 << 7
                                } else {
                                    0
                                },
                            },
                            origin,
                        ),
                    )?;
                }
            }
        }
    }

    read_symbols(elf, &mut parts, &code, typed)?;
    if let Some((id, size, bytes)) = shared {
        let name = only_arena(&parts)?;
        parts.data.insert(id, (name, size));
        parts.initial.insert(name.into(), Cow::Borrowed(bytes));
    }
    check_structures(&parts.inventory)?;
    Ok(parts)
}

/// Section of the global variables that a C program keeps in its arena.
const ARENA_DATA: &str = ".addr_space.1";

/// The arena for the global variables in [`ARENA_DATA`], which do not say
/// where they belong.
fn only_arena<'a>(parts: &Parts<'a>) -> Result<&'a str, Error> {
    let maps = &parts.inventory.maps;
    let mut arenas = parts
        .maps
        .values()
        .filter(|&&name| maps[name].layout.kind == ARENA);
    let (Some(&name), None) = (arenas.next(), arenas.next()) else {
        let reason = "global variables in an arena without exactly one arena";
        return Err(Error::Unsupported(reason.into()));
    };

    // Up to 4 GiB this is the size of a value that the object declared.
    if (1..=u32::MAX.into()).contains(&maps[name].extra) {
        return Err(Error::Invalid("arena with two values at its start"));
    }
    Ok(name)
}

/// Bytes of a symbol in its section.
fn contents(section: &[u8], start: u32, end: u32) -> Result<&[u8], Error> {
    section
        .get(start as usize..end as usize)
        .ok_or(Error::Invalid("symbol without contents"))
}

/// No two symbols may share bytes. `extents` has the end of each.
fn check_overlap(extents: &BTreeMap<Address, u32>) -> Result<(), Error> {
    let mut previous = None;
    for (&(id, start), &end) in extents {
        if previous.is_some_and(|(section, last)| section == id && start < last) {
            return Err(Error::Invalid("overlapping maps, functions or structures"));
        }
        previous = Some((id, end));
    }
    Ok(())
}

fn insert_table<'a>(
    tables: &mut BTreeMap<Address, &'a [u8]>,
    address: Address,
    bytes: &'a [u8],
) -> Result<(), Error> {
    if bytes.is_empty() || bytes.len() % 8 != 0 || address.1 % 8 != 0 {
        return Err(Error::Invalid("jump table alignment or size"));
    }

    // The caller refuses a second symbol at the same place.
    tables.insert(address, bytes);
    Ok(())
}

fn insert_entry<'a>(
    parts: &mut Parts<'a>,
    name: &'a str,
    address: Address,
    kind: Entry,
) -> Result<(), Error> {
    if parts.entries.len() >= 1024 {
        return Err(Error::Limit("entry count"));
    }
    if parts.entries.insert(name, address).is_some() {
        return Err(Error::Ambiguous(name.into()));
    }
    parts.inventory.programs.insert(name.into(), kind);
    Ok(())
}

fn read_symbols<'a>(
    elf: &Elf<'a>,
    parts: &mut Parts<'a>,
    code: &BTreeMap<usize, Option<Entry>>,
    mut typed: BTreeMap<String, (Map, u32)>,
) -> Result<(), Error> {
    let mut extents = BTreeMap::new();
    let mut records = Vec::new();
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
                structure::SECTION | fields::SECTION => {
                    let bytes = contents(section.data()?, start, end)?;
                    records.push((section_name, name, bytes));
                    None
                }
                "maps" => {
                    let bytes = contents(section.data()?, start, end)?;
                    let (map, undescribed) = definition(bytes, elf.is_little_endian())?;
                    if undescribed {
                        parts.undescribed.push(name);
                    }
                    Some(map)
                }
                ".maps" => {
                    let (map, width) = typed
                        .remove(name)
                        .ok_or(Error::Invalid("undeclared .maps symbol"))?;
                    if width != size {
                        return Err(Error::Bounds(name.into()));
                    }
                    Some(map)
                }
                ".jumptables" => {
                    let bytes = contents(section.data()?, start, end)?;
                    insert_table(&mut parts.tables, address, bytes)?;
                    None
                }
                _ => continue,
            };
            if let Some(map) = map {
                parts.maps.insert(address, name);
                insert_map(&mut parts.inventory, name, &map)?;
            }
        } else {
            let entry = code
                .get(&id)
                .ok_or(Error::Invalid("function outside executable section"))?;
            if size == 0 || size % 8 != 0 || start % 8 != 0 {
                return Err(Error::Invalid("function alignment or size"));
            }
            let bytes = contents(section.data()?, start, end)?;
            parts.functions.insert(address, bytes);
            if let Some(kind) = *entry {
                if name.is_empty() || !symbol.is_global() {
                    return Err(Error::Invalid("entry symbol"));
                }
                insert_entry(parts, name, address, kind)?;
            }
        }
        if extents.insert(address, end).is_some() {
            return Err(Error::Invalid(
                "duplicate address of a map, function, table or record",
            ));
        }
    }
    if !typed.is_empty() {
        return Err(Error::Invalid("BTF map missing ELF symbol"));
    }
    check_overlap(&extents)?;

    // Records that do not overlap take no more work than their section.
    for (section, name, bytes) in records {
        if section == fields::SECTION {
            set_fields(&mut parts.inventory, name, bytes, elf.is_little_endian())?;
        } else {
            insert_structure(&mut parts.inventory, name, bytes)?;
        }
    }
    for &id in code.keys() {
        if !parts.functions.contains_key(&(id, 0)) {
            return Err(Error::Invalid("missing function at start of section"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Plain;

    const HASH: [u32; 5] = [1, 4, 8, 16, 2];

    /// Decode words of either byte order, which must not matter.
    fn decode(words: &[u32]) -> Result<(Map, bool), Error> {
        let little: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        let big: Vec<_> = words.iter().flat_map(|word| word.to_be_bytes()).collect();
        let map = definition(&little, true);
        assert_eq!(map.as_ref().ok(), definition(&big, false).as_ref().ok());
        map
    }

    fn extended(extra: [u32; 2], types: u32, inner: &[u32]) -> Vec<u32> {
        let rest = [record::MARK, extra[0], extra[1], types];
        [&HASH[..], &rest, inner].concat()
    }

    #[test]
    fn fields_belong_to_a_map_or_to_the_maps_inside_it() {
        let lock = |bytes: &[u8], symbol: &str, words: &[u32]| {
            let mut inventory = Inventory::default();
            let (map, _) = definition(bytes, true).unwrap();
            insert_map(&mut inventory, "M", &map).unwrap();
            let record: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
            set_fields(&mut inventory, symbol, &record, true)?;
            let map = inventory.maps["M"];
            Ok::<_, Error>((map.fields, map.inner.map(|inner| inner.fields)))
        };
        let bytes = |words: &[u32]| -> Vec<u8> {
            words.iter().flat_map(|word| word.to_le_bytes()).collect()
        };
        let plain = bytes(&HASH);
        let good = &Fields::NONE.with(4, crate::SpinLock::FIELDS).record::<3>();
        let (own, inner) = lock(&plain, "__rsl_fields_M", good).unwrap();
        assert_eq!((own.as_slice()[0].offset, inner), (4, None));
        let outer = bytes(&extended([0, 0], 0, &HASH));
        let (own, inner) = lock(&outer, "__rsl_fields_M", good).unwrap();
        assert!(own.is_empty() && !inner.unwrap().is_empty());

        assert!(lock(&plain, "__rsl_fields_N", good).is_err());
        assert!(lock(&plain, "M", good).is_err());
        assert!(lock(&plain, "__rsl_fields_M", &good[..2]).is_err());
        let queue = bytes(&[22, 0, 8, 16, 0]);
        assert!(lock(&queue, "__rsl_fields_M", good).is_err());
    }

    #[test]
    fn variables_in_an_arena_need_exactly_one_without_another_value() {
        let parts = |arenas: &[(&'static str, u64)]| {
            let mut parts = Parts::default();
            let hash = decode(&HASH).unwrap().0;
            for (at, &(name, extra)) in (0..).zip([&[("HASH", 0)], arenas].concat().iter()) {
                let mut map = hash;
                map.extra = extra;
                if name != "HASH" {
                    map.layout.kind = ARENA;
                }
                parts.inventory.maps.insert(name.into(), map);
                parts.maps.insert((1, at * 20), name);
            }
            parts
        };
        for place in [0, 1 << 32, 1 << 36] {
            assert_eq!(only_arena(&parts(&[("HEAP", place)])).unwrap(), "HEAP");
        }
        for wrong in [&[][..], &[("HEAP", 0), ("OTHER", 0)]] {
            let found = only_arena(&parts(wrong));
            assert!(matches!(found, Err(Error::Unsupported(_))), "{wrong:?}");
        }
        for size in [1, u32::MAX.into()] {
            let found = only_arena(&parts(&[("HEAP", size)]));
            assert!(matches!(found, Err(Error::Invalid(_))), "{size}");
        }
    }

    #[test]
    fn a_number_is_the_length_of_an_array_or_the_only_constant_of_an_enum() {
        const SIGNED: u32 = 1 << 31;
        let records = [
            &[1u32, 1 << 24, 4, 1 << 24 | 32][..],
            &[0, 3 << 24, 0, 1, 1, 33],
            &[0, 2 << 24, 2],
            &[0, 19 << 24 | 1, 8, 1, 0, 16],
            &[0, 6 << 24 | 1, 4, 1, 7],
            &[0, SIGNED | 6 << 24 | 1, 4, 1, u32::MAX],
            &[0, 6 << 24 | 2, 4, 1, 7, 1, 8],
            &[0, 6 << 24, 4],
        ]
        .concat();
        let size = u32::try_from(records.len() * 4).unwrap();
        let mut bytes = [0xeb9fu16.to_ne_bytes(), [1, 0]].concat();
        for word in [24, 0, size, size, 3].iter().chain(&records) {
            bytes.extend(word.to_ne_bytes());
        }
        bytes.extend(b"\0N\0");
        let btf = Btf::parse(&bytes).unwrap();
        let ty = |id| btf.type_by_id(id).unwrap();
        assert_eq!((number(ty(3)).unwrap(), small(ty(3)).unwrap()), (33, 33));
        assert_eq!(number(ty(4)).unwrap(), 1 << 36);
        assert!(small(ty(4)).is_err());
        assert_eq!(small(ty(5)).unwrap(), 7);
        for id in [1, 2, 6, 7, 8] {
            assert!(number(ty(id)).is_err(), "{id}");
        }
    }

    #[test]
    fn a_plain_definition_has_an_optional_zero_id_and_pinning() {
        for (rest, pinned) in [
            (&[][..], false),
            (&[0], false),
            (&[0, 0], false),
            (&[0, 1], true),
        ] {
            let (map, undescribed) = decode(&[&HASH[..], rest].concat()).unwrap();
            assert_eq!((map.pin_by_name, undescribed), (pinned, false));
            assert_eq!((map.extra, map.inner), (0, None));
            assert_eq!((map.layout.kind, map.layout.max_entries), (1, 16));
            assert_eq!(map.layout.flags, 2);
        }
        for rest in [&[1][..], &[0, 2], &[0, 0, 0], &[record::MARK ^ 1]] {
            assert!(decode(&[&HASH[..], rest].concat()).is_err(), "{rest:?}");
        }
        assert!(decode(&HASH[..4]).is_err());
        assert!(definition(&[0; 21], true).is_err());
        assert!(definition(&[], true).is_err());

        // A hostile object cannot make this function call itself for long.
        let level: Vec<u8> = [12, 4, 4, 1, 0, record::MARK, 0, 0, 0]
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        assert!(definition(&level.repeat(3), true).is_err());
        assert!(definition(&level.repeat(100_000), true).is_err());
    }

    #[test]
    fn a_marked_definition_carries_a_parameter_types_and_one_inner_map() {
        let (map, undescribed) = decode(&extended([3, 1], 0, &[])).unwrap();
        assert_eq!((map.extra, undescribed), (3 | 1 << 32, false));
        assert_eq!(map.inner, None);
        assert!(decode(&extended([0, 0], 1, &[])).unwrap().1);

        let inner = |words: &[u32]| decode(&extended([0, 0], 0, words)).map(|(map, _)| map.inner);
        let plain = inner(&HASH).unwrap().unwrap();
        assert_eq!((plain.layout.value_size, plain.extra), (8, 0));
        let bloom = inner(&extended([4, 0], 0, &[])).unwrap().unwrap();
        assert_eq!(bloom.extra, 4);

        // Every shorter form of a complete definition is damaged.
        let complete = extended([0, 0], 0, &HASH);
        for len in (6..complete.len()).filter(|&len| len != 9) {
            assert!(decode(&complete[..len]).is_err(), "{len} words");
        }
        assert!(decode(&extended([0, 0], 2, &[])).is_err());
        for bad in [
            &extended([0, 0], 1, &[])[..],
            &extended([0, 0], 0, &HASH),
            &[0, 4, 8, 16, 0],
            &[1, 4, 8, 16, 0, 0, 1],
        ] {
            assert!(inner(bad).is_err(), "{bad:?}");
        }
    }
}
