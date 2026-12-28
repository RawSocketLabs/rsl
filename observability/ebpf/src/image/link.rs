//! Link native-order BPF instructions. LLVM uses REL (in-place addends).
//! See <https://docs.kernel.org/bpf/llvm_reloc.html> and RFC 9669 section 3.

use std::collections::BTreeMap;
use std::sync::Arc;

use object::elf;
use object::read::elf::SectionHeader;
use object::{Object, ObjectSection, ObjectSymbol, SectionIndex, SectionKind, SymbolIndex};

use super::declarations::{Address, Parts};
use super::relocate::{CoreRelocation, Patched, Patches};
use super::{Elf, Entry, Error};

/// One entry followed by its reachable functions, each present once.
/// Map descriptor immediates remain zero until the loader owns the maps.
#[derive(Clone, Debug)]
pub struct Program {
    /// Kind of program and its declared properties.
    pub entry: Entry,

    /// Native-order instructions.
    bytes: Vec<u8>,

    /// Instruction index and map name for each deferred descriptor.
    maps: Vec<(u32, Arc<str>)>,

    /// Pairs of linked instruction index and local BTF ID.
    functions: Vec<[u32; 2]>,

    /// CO-RE results in the final instruction coordinate system.
    core: Vec<CoreRelocation>,
}

impl Program {
    /// Linked bytecode in eight-byte instruction slots.
    #[must_use]
    pub fn instructions(&self) -> &[u8] {
        &self.bytes
    }

    /// Map references as (instruction index, logical map name).
    pub fn map_relocations(&self) -> impl ExactSizeIterator<Item = (u32, &str)> {
        self.maps.iter().map(|(i, name)| (*i, name.as_ref()))
    }

    /// Kernel function records as (instruction index, local BTF ID).
    #[must_use]
    pub fn function_info(&self) -> &[[u32; 2]] {
        &self.functions
    }

    /// All CO-RE sites in linked instruction order, including subprograms.
    /// An empty slice denotes an entry that needs no target-specific patches.
    #[must_use]
    pub fn core_relocations(&self) -> &[CoreRelocation] {
        &self.core
    }
}

/// Destination of a reference embedded in code.
enum Target {
    /// An ordinary call or a callback address.
    Function(Address),

    /// A descriptor, optionally with a data byte offset.
    Map(Arc<str>, Option<u32>),

    /// A checked replacement for this instruction and any wide continuation.
    Core(Patched),
}

/// Relocations keyed by site, then grouped by function during decoding.
type Relocations = BTreeMap<Address, (u32, Address)>;

fn relocations(elf: &Elf<'_>) -> Result<Relocations, Error> {
    let mut items = BTreeMap::new();
    let endian = elf.endian();
    for (index, header) in elf.elf_section_table().enumerate() {
        let kind = header.sh_type(endian);
        if !matches!(kind, elf::SHT_REL | elf::SHT_RELA) {
            continue;
        }
        let id = header.sh_info(endian) as usize;
        let section = elf.section_by_index(SectionIndex(id))?;
        if section.kind() != SectionKind::Text {
            let name = section.name()?;
            if matches!(name, ".BTF" | ".BTF.ext") || name.starts_with(".debug") {
                continue;
            }
            return Err(Error::Unsupported(format!("relocations in {name}")));
        }
        if kind != elf::SHT_REL
            || header.sh_entsize(endian) != 16
            || header.sh_link(endian) as usize != elf.elf_symbol_table().section().0
        {
            return Err(Error::Invalid("code relocation table"));
        }
        let bytes = elf.section_by_index(index)?.data()?;
        if bytes.len() % 16 != 0 {
            return Err(Error::Invalid("short code relocation"));
        }
        for record in bytes.chunks_exact(16) {
            if items.len() >= 262_144 {
                return Err(Error::Limit("code relocations"));
            }
            let offset = u64::from_ne_bytes(record[..8].try_into().expect("REL offset"));
            let info = u64::from_ne_bytes(record[8..].try_into().expect("REL info"));
            let sym = elf.symbol_by_index(SymbolIndex((info >> 32) as usize))?;
            let Some(target) = sym.section_index() else {
                return Err(Error::Unsupported(format!(
                    "external symbol {}",
                    sym.name()?
                )));
            };
            let address = (
                target.0,
                u32::try_from(sym.address()).map_err(|_| Error::Invalid("symbol address"))?,
            );
            if offset >= section.size()
                || offset % 8 != 0
                || items
                    .insert(
                        (
                            id,
                            u32::try_from(offset)
                                .map_err(|_| Error::Invalid("relocation offset"))?,
                        ),
                        (
                            u32::try_from(info & 0xffff_ffff).expect("low word"),
                            address,
                        ),
                    )
                    .is_some()
            {
                return Err(Error::Invalid("duplicate or invalid relocation offset"));
            }
        }
    }
    Ok(items)
}

fn src(regs: u8) -> u8 {
    if cfg!(target_endian = "little") {
        regs >> 4
    } else {
        regs & 15
    }
}

fn set_src(regs: &mut u8, source: u8) {
    *regs = if cfg!(target_endian = "little") {
        (*regs & 15) | (source << 4)
    } else {
        (*regs & 0xf0) | source
    };
}

fn slot_index(pos: usize) -> Result<u32, Error> {
    u32::try_from(pos / 8).map_err(|_| Error::Limit("instruction index"))
}

fn adjusted((section, offset): Address, delta: i64) -> Result<Address, Error> {
    let dest = u32::try_from(i64::from(offset) + delta)
        .map_err(|_| Error::Invalid("relocation addend"))?;
    Ok((section, dest))
}

/// Decode once, including intra-section calls already resolved by LLVM.
fn decode(
    base: Address,
    body: &[u8],
    rels: &mut Relocations,
    core: &mut Patches,
    parts: &Parts<'_>,
    names: &BTreeMap<&str, Arc<str>>,
    references: &mut usize,
) -> Result<Vec<(usize, Target)>, Error> {
    let mut fixes = Vec::new();
    let mut at = 0;
    while at < body.len() {
        let slot = &body[at..at + 8];
        let site = (
            base.0,
            base.1 + u32::try_from(at).map_err(|_| Error::Limit("code bytes"))?,
        );
        let imm = i64::from(i32::from_ne_bytes(slot[4..].try_into().expect("immediate")));
        let source = src(slot[1]);
        let wide = slot[0] == 0x18;
        if wide && body.get(at + 8..at + 12) != Some(&[0; 4]) {
            return Err(Error::Invalid("truncated or invalid wide instruction"));
        }
        let reference = if let Some(patch) = core.remove(&site) {
            if rels.contains_key(&site) {
                return Err(Error::Invalid("overlapping CO-RE and ELF relocation"));
            }
            Some(Target::Core(patch.apply(&body[at..], source)?))
        } else {
            match (slot[0], rels.remove(&site)) {
                (0x85, Some((10, target))) if source == 1 => {
                    Some(Target::Function(adjusted(target, (imm + 1) * 8)?))
                }
                (0x85, None) if source == 1 => {
                    Some(Target::Function(adjusted(site, (imm + 1) * 8)?))
                }
                (0x18, Some((1, target))) if source == 0 && body[at + 12..at + 16] == [0; 4] => {
                    let addr = adjusted(target, imm)?;
                    if let Some(name) = parts.data.get(&addr.0) {
                        if addr.1 >= parts.inventory.maps[*name].layout.value_size {
                            return Err(Error::Bounds((*name).into()));
                        }
                        Some(Target::Map(names[name].clone(), Some(addr.1)))
                    } else if let Some(name) = parts.maps.get(&addr) {
                        Some(Target::Map(names[name].clone(), None))
                    } else if parts.functions.contains_key(&addr) {
                        Some(Target::Function(addr))
                    } else {
                        return Err(Error::Invalid("wide relocation destination"));
                    }
                }
                (_, Some((kind, _))) => {
                    return Err(Error::Unsupported(format!(
                        "relocation {kind} for opcode {:#x}",
                        slot[0]
                    )));
                }
                (0x18 | 0x85, None) if source != 0 => {
                    return Err(Error::Invalid("unresolved pseudo instruction"));
                }
                _ => None,
            }
        };
        if let Some(target) = reference {
            if let Target::Function(address) = &target {
                if !parts.functions.contains_key(address) {
                    return Err(Error::Invalid("call target is not a function start"));
                }
            }
            *references = references
                .checked_sub(1)
                .ok_or(Error::Limit("references"))?;
            fixes.push((at, target));
        }
        at += if wide { 16 } else { 8 };
    }
    Ok(fixes)
}

/// Discover targets iteratively so deep or cyclic inputs cannot grow the
/// host stack. The kernel verifier decides whether the call graph is legal.
pub(super) fn link(
    elf: &Elf<'_>,
    parts: &Parts<'_>,
    types: &BTreeMap<Address, u32>,
    mut core: Patches,
) -> Result<BTreeMap<String, Arc<Program>>, Error> {
    let mut rels = relocations(elf)?;
    let names = parts
        .inventory
        .maps
        .keys()
        .map(|s| (s.as_str(), Arc::from(s.as_str())))
        .collect();
    let mut graph = BTreeMap::new();
    let mut references = 262_144usize;
    for (&start, body) in &parts.functions {
        let fixes = decode(
            start,
            body,
            &mut rels,
            &mut core,
            parts,
            &names,
            &mut references,
        )?;
        graph.insert(start, fixes);
    }
    if !rels.is_empty() || !core.is_empty() {
        return Err(Error::Invalid("relocation outside an instruction"));
    }
    let mut result = BTreeMap::new();
    let mut remaining = 32usize << 20;
    for (&name, &entry) in &parts.entries {
        let mut program = Program {
            entry: parts.inventory.programs[name],
            bytes: Vec::new(),
            maps: Vec::new(),
            functions: Vec::new(),
            core: Vec::new(),
        };
        let mut order = Vec::new();
        let mut queue = vec![entry];
        let mut positions = BTreeMap::new();
        while let Some(start) = queue.pop() {
            if positions.contains_key(&start) {
                continue;
            }
            let body = parts.functions[&start];
            let pos = program.bytes.len();
            remaining = remaining
                .checked_sub(body.len())
                .ok_or(Error::Limit("linked bytes"))?;
            if pos + body.len() > 8_000_000 {
                return Err(Error::Limit("instructions per program"));
            }
            positions.insert(start, pos);
            order.push(start);
            if !types.is_empty() {
                let &ty = types
                    .get(&start)
                    .ok_or(Error::Invalid("incomplete function info"))?;
                program.functions.push([slot_index(pos)?, ty]);
            }
            program.bytes.extend_from_slice(body);
            for (_, target) in &graph[&start] {
                if let Target::Function(address) = target {
                    queue.push(*address);
                }
            }
        }
        for start in order {
            for (offset, target) in &graph[&start] {
                let at = positions[&start] + offset;
                let slot = &mut program.bytes[at..];
                let (source, immediate) = match target {
                    Target::Core(patch) => {
                        program.core.push(patch.write(slot, slot_index(at)?));
                        continue;
                    }
                    Target::Function(dest) => {
                        let callback = slot[0] == 0x18;
                        let delta = i32::try_from(positions[dest] / 8)
                            .map_err(|_| Error::Limit("call destination"))?
                            - i32::try_from(at / 8).map_err(|_| Error::Limit("call site"))?
                            - 1;
                        (if callback { 4 } else { 1 }, delta)
                    }
                    Target::Map(map, value) => {
                        program.maps.push((slot_index(at)?, map.clone()));
                        slot[12..16].copy_from_slice(&value.unwrap_or(0).to_ne_bytes());
                        (if value.is_some() { 2 } else { 1 }, 0)
                    }
                };
                set_src(&mut slot[1], source);
                slot[4..8].copy_from_slice(&immediate.to_ne_bytes());
            }
        }
        result.insert(name.into(), Arc::new(program));
    }
    Ok(result)
}
