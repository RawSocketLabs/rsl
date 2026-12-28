//! Link native-order BPF instructions. LLVM uses REL (in-place addends).
//! See <https://docs.kernel.org/bpf/llvm_reloc.html> and RFC 9669 section 3.

use std::collections::{BTreeMap, btree_map};
use std::num::NonZeroU32;
use std::str::from_utf8;
use std::sync::Arc;

use btf::{Btf, Kind};
use object::elf;
use object::read::elf::SectionHeader;
use object::{Object, ObjectSection, ObjectSymbol, SectionIndex, SectionKind, SymbolIndex};

use super::declarations::{Address, Parts};
use super::kernel::{Item, Kernel, Lacking};
use super::metadata::Lines;
use super::relocate::{CoreRelocation, Patched, Patches, essential};
use super::{Elf, Entry, Error};

/// Opcode of the instruction that loads 64 bits and takes two slots.
const WIDE: u8 = 0x18;

/// Linux accepts no program that uses more maps, and each table is one.
const MAX_TABLES: usize = 64;

/// Where the instructions of one `match` or `switch` continue. Linux takes
/// such a table as a map that belongs to a single loaded program.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JumpTable {
    /// Instructions that load the address of the table.
    pub sites: Vec<u32>,

    /// Index of the instruction for each case.
    pub targets: Vec<u32>,
}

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

    /// Linked instruction index, then its place in the source.
    lines: Vec<[u32; 4]>,

    /// Module type information that calls refer to by their offset field,
    /// counted from one.
    modules: Vec<NonZeroU32>,

    /// Instruction index and module of each address of a module's variable.
    variables: Vec<(u32, NonZeroU32)>,

    /// Tables keyed by their offset in the section of the object.
    tables: BTreeMap<u32, JumpTable>,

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

    /// Where instructions come from, for the messages of Linux. Each record has
    /// an instruction index, the offsets of the file name and of the text of
    /// the line among the names of the type information, and the line number
    /// times 1024 plus the column.
    ///
    /// This is empty unless every function of the program has such a record for
    /// its first instruction, because Linux takes nothing less.
    #[must_use]
    pub fn line_info(&self) -> &[[u32; 4]] {
        &self.lines
    }

    /// Kernel object IDs of the module type information that the calls of
    /// this program need, in the order of their offset fields, from one.
    #[must_use]
    pub fn modules(&self) -> &[NonZeroU32] {
        &self.modules
    }

    /// Addresses of module variables, as (instruction index, object ID of
    /// the module's type information).
    #[must_use]
    pub fn module_variables(&self) -> &[(u32, NonZeroU32)] {
        &self.variables
    }

    /// Tables for the indirect jumps of this program. The immediates at
    /// their sites remain zero until the loader makes the maps.
    pub fn jump_tables(&self) -> impl ExactSizeIterator<Item = &JumpTable> {
        self.tables.values()
    }

    /// Position of a module in the table that calls refer to.
    fn module(&mut self, module: Option<NonZeroU32>) -> Result<i16, Error> {
        let Some(module) = module else {
            return Ok(0);
        };
        let at = self.modules.iter().position(|&id| id == module);
        let at = at.unwrap_or_else(|| {
            self.modules.push(module);
            self.modules.len() - 1
        });

        // Linux takes at most 256 for one program.
        i16::try_from(at + 1)
            .ok()
            .filter(|&n| n <= 256)
            .ok_or(Error::Limit("modules per program"))
    }

    /// Point the instruction at this byte to its target.
    fn connect(
        &mut self,
        at: usize,
        target: &Target,
        positions: &BTreeMap<Address, usize>,
        remaining: &mut usize,
    ) -> Result<(), Error> {
        let slot = &mut self.bytes[at..];
        let (source, immediate) = match target {
            Target::Core(patch) => {
                self.core.push(patch.write(slot, slot_index(at)?));
                return Ok(());
            }
            // The verifier has to prove that nothing gets here.
            Target::Call(None) => {
                slot[..8].copy_from_slice(&absent());
                return Ok(());
            }
            Target::Null => {
                slot[4..8].fill(0);
                return Ok(());
            }
            Target::Address(None) => {
                slot[..8].copy_from_slice(&absent());
                slot[8..16].copy_from_slice(&absent());
                return Ok(());
            }
            Target::Call(Some(item)) => {
                let module = self.module(item.module)?;
                self.bytes[at + 2..at + 4].copy_from_slice(&module.to_ne_bytes());
                (2, type_id(*item)?)
            }
            Target::Address(Some(item)) => {
                if let Some(module) = item.module {
                    self.variables.push((slot_index(at)?, module));
                }
                (3, type_id(*item)?)
            }
            Target::Function(dest) => {
                let callback = slot[0] == WIDE;
                let delta = i32::try_from(positions[dest] / 8)
                    .map_err(|_| Error::Limit("call destination"))?
                    - i32::try_from(at / 8).map_err(|_| Error::Limit("call site"))?
                    - 1;
                (if callback { 4 } else { 1 }, delta)
            }
            Target::Map(map, value) => {
                self.maps.push((slot_index(at)?, map.clone()));
                slot[12..16].copy_from_slice(&value.unwrap_or(0).to_ne_bytes());
                (if value.is_some() { 2 } else { 1 }, 0)
            }
            Target::Table(table) => {
                self.jump(slot_index(at)?, table, positions, remaining)?;
                (2, 0)
            }
        };
        let slot = &mut self.bytes[at..];
        set_src(&mut slot[1], source);
        slot[4..8].copy_from_slice(&immediate.to_ne_bytes());
        Ok(())
    }

    /// Note a use of a table, and place its targets at the first one.
    fn jump(
        &mut self,
        site: u32,
        table: &Table,
        positions: &BTreeMap<Address, usize>,
        remaining: &mut usize,
    ) -> Result<(), Error> {
        if let Some(known) = self.tables.get_mut(&table.start) {
            known.sites.push(site);
            return Ok(());
        }
        if self.tables.len() == MAX_TABLES {
            return Err(Error::Limit("jump tables per program"));
        }
        *remaining = remaining
            .checked_sub(table.targets.len() * 8)
            .ok_or(Error::Limit("linked bytes"))?;
        let function = slot_index(positions[&table.function])?;
        let targets = table.targets.iter().map(|target| function + target);
        let placed = JumpTable {
            sites: vec![site],
            targets: targets.collect(),
        };
        self.tables.insert(table.start, placed);
        Ok(())
    }

    /// All CO-RE sites in linked instruction order, including subprograms.
    /// An empty slice denotes an entry that needs no target-specific patches.
    #[must_use]
    pub fn core_relocations(&self) -> &[CoreRelocation] {
        &self.core
    }
}

/// A jump table before its function has a place in a program.
struct Table {
    /// Offset in the section of tables.
    start: u32,

    /// The only function that jumps through it.
    function: Address,

    /// Instruction indexes in this function.
    targets: Vec<u32>,
}

impl Table {
    /// Linux wants every jump to stay in its function, and to reach the
    /// first half of an instruction that takes two slots.
    fn read(bytes: &[u8], start: u32, function: Address, body: &[u8]) -> Result<Self, Error> {
        let first = |slot: usize| slot == 0 || body[(slot - 1) * 8] != WIDE;
        let target = |value: &[u8]| {
            u64::from_ne_bytes(value.try_into().expect("eight bytes"))
                .checked_sub(u64::from(function.1))
                .filter(|&offset| offset < body.len() as u64 && offset % 8 == 0)
                .and_then(|offset| u32::try_from(offset / 8).ok())
                .filter(|&slot| first(slot as usize))
                .ok_or(Error::Invalid("jump out of the function"))
        };
        Ok(Self {
            start,
            function,
            targets: bytes
                .chunks_exact(8)
                .map(target)
                .collect::<Result<_, _>>()?,
        })
    }
}

/// Destination of a reference embedded in code.
enum Target {
    /// An ordinary call or a callback address.
    Function(Address),

    /// A descriptor, optionally with a data byte offset.
    Map(Arc<str>, Option<u32>),

    /// The table of an indirect jump.
    Table(Arc<Table>),

    /// A function of the kernel, unless it has none of that name and the
    /// program checks for it.
    Call(Option<Item>),

    /// The address of a variable or function of the kernel, with the same
    /// exception.
    Address(Option<Item>),

    /// Zero, for something that the kernel lacks and C declares as weak.
    Null,

    /// A checked replacement for this instruction and any wide continuation.
    Core(Patched),
}

/// What a relocation refers to.
enum Symbol<'data> {
    /// A position in the object.
    Defined(Address),

    /// Something that the object declares and the kernel defines.
    External(External<'data>),
}

/// Something of the kernel, as the object declares it.
#[derive(Clone, Copy)]
struct External<'data> {
    /// Its name, maybe with a suffix like `___v2`. A C program tells several
    /// declarations of one function apart with it.
    name: &'data str,

    /// Whether the program works without it.
    weak: bool,
}

/// Relocations keyed by site, then grouped by function during decoding.
type Relocations<'data> = BTreeMap<Address, (u32, Symbol<'data>)>;

/// Names outside of the object.
pub(super) struct Externals<'a> {
    /// Where to look.
    kernel: Kernel<'a>,

    /// What may be absent, because the program checks for it.
    lacking: Lacking<'a>,

    /// Functions of the kernel by the name with a suffix that the object has
    /// for them.
    variants: BTreeMap<&'a str, Item>,
}

impl<'a> Externals<'a> {
    /// Prepare for these undefined names. The kernel has some functions with a
    /// suffix of their own. If it lacks a whole name, the suffix is one of the
    /// object, and then the declared parameters have to fit as well.
    pub(super) fn new(
        kernel: Kernel<'a>,
        lacking: Lacking<'a>,
        names: &[&'a str],
        types: Option<&Btf<'_>>,
    ) -> Result<Self, Error> {
        let mut wanted = BTreeMap::new();
        for &name in names {
            let base = plain(name);
            if base != name && kernel.function(name)?.is_none() {
                wanted.extend(kernel.function(base)?.map(|item| (name, item)));
            }
        }
        let mut variants = BTreeMap::new();
        if let Some(types) = types.filter(|_| !wanted.is_empty()) {
            for own in types.definitions() {
                let name = types.identifier_at(own.name_offset());
                let name = name.ok().and_then(|name| from_utf8(name).ok());
                let found = name.and_then(|name| wanted.get_key_value(name));
                if let Some((&name, &item)) = found.filter(|_| own.kind() == Kind::Function) {
                    if kernel.has_signature(item, types, own.id())? {
                        variants.insert(name, item);
                    }

                    // Another declaration of the same name does not count.
                    wanted.remove(name);
                }
            }
        }
        Ok(Self {
            kernel,
            lacking,
            variants,
        })
    }

    fn find(&self, name: &str) -> Result<Option<Item>, Error> {
        let exact = self.kernel.function(name)?;
        Ok(exact.or_else(|| self.variants.get(name).copied()))
    }

    fn function(&self, external: External<'_>) -> Result<Target, Error> {
        let External { name, weak } = external;
        self.kernel.require(name)?;
        match self.find(name)? {
            None if !weak && !self.lacking.function(name) => Err(Error::Absent(name.into())),
            item => Ok(Target::Call(item)),
        }
    }

    /// The address of a variable. C programs also compare that of a function
    /// with zero to learn whether it exists.
    fn address(&self, external: External<'_>) -> Result<Target, Error> {
        let External { name, weak } = external;
        self.kernel.require(name)?;
        let found = match self.kernel.variable(name)? {
            None => self.find(name)?,
            variable => variable,
        };
        match found {
            None if weak => Ok(Target::Null),
            None if !self.lacking.variable(name) => Err(Error::Absent(name.into())),
            item => Ok(Target::Address(item)),
        }
    }
}

/// The name without a suffix like `___v2`.
fn plain(name: &str) -> &str {
    // The cut is next to an underscore, so it is between two characters.
    name.get(..essential(name.as_bytes()).len()).unwrap_or(name)
}

/// Names that the object leaves to the kernel, with and without a suffix.
pub(super) fn undefined<'data>(elf: &Elf<'data>) -> Result<Vec<&'data str>, Error> {
    let mut names = Vec::new();
    for symbol in elf.symbols().filter(ObjectSymbol::is_undefined) {
        let name = symbol.name()?;
        names.extend([name, plain(name)]);
    }
    Ok(names)
}

fn relocations<'data>(elf: &Elf<'data>) -> Result<Relocations<'data>, Error> {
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
            let symbol = match sym.section_index() {
                Some(section) => Symbol::Defined((
                    section.0,
                    u32::try_from(sym.address()).map_err(|_| Error::Invalid("symbol address"))?,
                )),
                None if sym.is_undefined() && !sym.name()?.is_empty() => {
                    Symbol::External(External {
                        name: sym.name()?,
                        weak: sym.is_weak(),
                    })
                }
                None => return Err(Error::Invalid("relocation symbol")),
            };
            if offset >= section.size()
                || offset % 8 != 0
                || items
                    .insert(
                        (
                            id,
                            u32::try_from(offset)
                                .map_err(|_| Error::Invalid("relocation offset"))?,
                        ),
                        (u32::try_from(info & 0xffff_ffff).expect("low word"), symbol),
                    )
                    .is_some()
            {
                return Err(Error::Invalid("duplicate or invalid relocation offset"));
            }
        }
    }
    Ok(items)
}

pub(crate) fn src(regs: u8) -> u8 {
    if cfg!(target_endian = "little") {
        regs >> 4
    } else {
        regs & 15
    }
}

pub(crate) fn set_src(regs: &mut u8, source: u8) {
    *regs = if cfg!(target_endian = "little") {
        (*regs & 15) | (source << 4)
    } else {
        (*regs & 0xf0) | source
    };
}

/// Call of a helper that does not exist, whose number stands out in the log
/// of the verifier.
fn absent() -> [u8; 8] {
    let [a, b, c, d] = 2_002_000_000i32.to_ne_bytes();
    [0x85, 0, 0, 0, a, b, c, d]
}

fn type_id(item: Item) -> Result<i32, Error> {
    i32::try_from(item.id).map_err(|_| Error::Limit("BTF type ID"))
}

fn slot_index(pos: usize) -> Result<u32, Error> {
    u32::try_from(pos / 8).map_err(|_| Error::Limit("instruction index"))
}

/// The source of a function that is linked at this byte.
fn within(start: Address, body: &[u8], pos: usize, lines: &Lines) -> Result<Vec<[u32; 4]>, Error> {
    let (section, first) = start;
    lines
        .range(start..=(section, u32::MAX))
        .map(|(&(_, offset), source)| ((offset - first) as usize, source))
        .take_while(|(at, _)| *at < body.len())
        // Linux refuses the second half of a wide instruction.
        .filter(|(at, _)| body[*at] != 0)
        .map(|(at, &[file, text, place])| Ok([slot_index(pos + at)?, file, text, place]))
        .collect()
}

fn adjusted((section, offset): Address, delta: i64) -> Result<Address, Error> {
    let dest = u32::try_from(i64::from(offset) + delta)
        .map_err(|_| Error::Invalid("relocation addend"))?;
    Ok((section, dest))
}

/// What instructions can refer to.
struct Scope<'a, 'data> {
    /// Functions, maps and data of the object.
    parts: &'a Parts<'data>,

    /// Map names, shared by all references.
    names: BTreeMap<&'a str, Arc<str>>,

    /// Tables read so far, by their offset.
    tables: BTreeMap<u32, Arc<Table>>,

    /// Things of the kernel.
    externals: Externals<'a>,

    /// References that the object may still have.
    remaining: usize,
}

impl Scope<'_, '_> {
    /// The table at this address, for a jump in the function at `base`.
    fn table(&mut self, address: Address, base: Address, body: &[u8]) -> Result<Target, Error> {
        let table = match self.tables.entry(address.1) {
            btree_map::Entry::Occupied(known) => known.into_mut(),
            btree_map::Entry::Vacant(place) => {
                let bytes = self.parts.tables[&address];
                place.insert(Arc::new(Table::read(bytes, address.1, base, body)?))
            }
        };
        if table.function != base {
            return Err(Error::Invalid("jump table of another function"));
        }
        Ok(Target::Table(table.clone()))
    }
}

/// Decode once, including intra-section calls already resolved by LLVM.
fn decode(
    base: Address,
    body: &[u8],
    rels: &mut Relocations<'_>,
    core: &mut Patches,
    scope: &mut Scope<'_, '_>,
) -> Result<Vec<(usize, Target)>, Error> {
    let parts = scope.parts;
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
        let wide = slot[0] == WIDE;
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
                // LLVM leaves -1, the offset of a call to its own symbol.
                (0x85, Some((10, Symbol::External(it)))) if source == 1 && imm == -1 => {
                    Some(scope.externals.function(it)?)
                }
                (WIDE, Some((1, Symbol::External(it))))
                    if source == 0 && imm == 0 && body[at + 12..at + 16] == [0; 4] =>
                {
                    Some(scope.externals.address(it)?)
                }
                (0x85, Some((10, Symbol::Defined(target)))) if source == 1 => {
                    Some(Target::Function(adjusted(target, (imm + 1) * 8)?))
                }
                (0x85, None) if source == 1 => {
                    Some(Target::Function(adjusted(site, (imm + 1) * 8)?))
                }
                (WIDE, Some((1, Symbol::Defined(target))))
                    if source == 0 && body[at + 12..at + 16] == [0; 4] =>
                {
                    let addr = adjusted(target, imm)?;
                    if let Some(&(name, size)) = parts.data.get(&addr.0) {
                        if addr.1 >= size {
                            return Err(Error::Bounds(name.into()));
                        }
                        Some(Target::Map(scope.names[name].clone(), Some(addr.1)))
                    } else if let Some(name) = parts.maps.get(&addr) {
                        Some(Target::Map(scope.names[name].clone(), None))
                    } else if parts.tables.contains_key(&addr) {
                        Some(scope.table(addr, base, body)?)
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
                (WIDE | 0x85, None) if source != 0 => {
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
            scope.remaining = scope
                .remaining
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
    lines: &Lines,
    mut core: Patches,
    externals: Externals<'_>,
) -> Result<BTreeMap<String, Arc<Program>>, Error> {
    let mut rels = relocations(elf)?;
    let names = parts
        .inventory
        .maps
        .keys()
        .map(|s| (s.as_str(), Arc::from(s.as_str())))
        .collect();
    let mut scope = Scope {
        parts,
        names,
        tables: BTreeMap::new(),
        externals,
        remaining: 262_144,
    };
    let mut graph = BTreeMap::new();
    for (&start, body) in &parts.functions {
        let fixes = decode(start, body, &mut rels, &mut core, &mut scope)?;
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
            lines: Vec::new(),
            modules: Vec::new(),
            variables: Vec::new(),
            tables: BTreeMap::new(),
            core: Vec::new(),
        };
        let mut order = Vec::new();
        let mut queue = vec![entry];
        let mut positions = BTreeMap::new();
        let mut traceable = !types.is_empty();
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
                traceable &= lines.contains_key(&start);
                program.lines.extend(within(start, body, pos, lines)?);
            }
            program.bytes.extend_from_slice(body);
            for (_, target) in &graph[&start] {
                if let Target::Function(address) = target {
                    queue.push(*address);
                }
            }
        }
        if !traceable {
            program.lines.clear();
        }
        for start in order {
            for (offset, target) in &graph[&start] {
                let at = positions[&start] + offset;
                program.connect(at, target, &positions, &mut remaining)?;
            }
        }
        result.insert(name.into(), Arc::new(program));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::section::ProgramSection;
    use object::write::Object as File;
    use object::{Architecture, BinaryFormat, Endianness};

    #[test]
    fn a_program_has_lines_only_if_each_function_starts_with_one() {
        let exit = [0x95, 0, 0, 0, 0, 0, 0, 0];
        let mut calls = [exit, exit].concat();
        calls[0] = 0x85;
        calls[1] = if cfg!(target_endian = "little") {
            0x10
        } else {
            1
        };
        calls[4..8].copy_from_slice(&1i32.to_ne_bytes());

        // The first program calls the function between the two.
        let mut parts = Parts::default();
        let functions = [(0, &calls[..]), (16, &exit[..]), (24, &exit[..])];
        for (offset, body) in functions {
            parts.functions.insert((1, offset), body);
        }
        for (name, offset) in [("calls", 0), ("alone", 24)] {
            let entry = Entry::from(ProgramSection::Xdp);
            parts.entries.insert(name, (1, offset));
            parts.inventory.programs.insert(name.into(), entry);
        }
        let file = File::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
        let file = file.write().unwrap();
        let elf = Elf::parse(file.as_slice()).unwrap();
        let types = BTreeMap::from([((1, 0), 1), ((1, 16), 2), ((1, 24), 3)]);
        let counts = |lines: &Lines| {
            let externals = Externals::new(Kernel::default(), Lacking::default(), &[], None);
            let externals = externals.unwrap();
            let linked = link(&elf, &parts, &types, lines, Patches::default(), externals);
            let linked = linked.unwrap();
            ["calls", "alone"].map(|name| {
                let program = &linked[name];
                (program.function_info().len(), program.line_info().len())
            })
        };
        let place = [1, 2, 3];
        let mut lines = Lines::from([((1, 0), place), ((1, 8), place), ((1, 24), place)]);
        assert_eq!(counts(&lines), [(2, 0), (1, 1)]);
        lines.insert((1, 16), place);
        assert_eq!(counts(&lines), [(2, 3), (1, 1)]);
    }

    #[test]
    fn lines_move_with_their_function() {
        // A wide instruction in the middle takes two slots.
        let mut body = [1; 32];
        body[16] = 0;
        let place = |line| [1, 2, line];
        let lines = Lines::from([
            ((3, 32), place(1)),
            ((3, 40), place(2)),
            ((3, 48), place(3)),
            ((3, 56), place(4)),
            ((3, 64), place(5)),
            ((4, 40), place(6)),
        ]);
        let moved = within((3, 40), &body, 80, &lines).unwrap();
        assert_eq!(moved, [[10, 1, 2, 2], [11, 1, 2, 3], [13, 1, 2, 5]]);
    }
}
