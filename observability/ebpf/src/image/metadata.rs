//! Turn LLVM DATASEC and function records into kernel-facing metadata.
//! The caller has already required the host's byte order.

use std::collections::BTreeMap;

use btf::{Btf, Definition, Kind};
use object::{Object, ObjectSection, ObjectSymbol, SectionIndex, SymbolKind, SymbolScope};

use super::declarations::{Address, Parts};
use super::objects::{self, Shape, Shapes};
use super::relocate;
use super::{Elf, Error, Layout};
use crate::fields::{Field, FieldKind, Fields, Name};
use crate::producer::object::SECTION;

/// Where instructions come from: offsets of a file name and of a line of text
/// among the names of the type information, then the numbers of the line and
/// column in one word.
pub(super) type Lines = BTreeMap<Address, [u32; 3]>;

/// Type data for map creation, callbacks and function prototypes.
#[derive(Default)]
pub(super) struct Metadata {
    /// Copy with relocated variable offsets and section lengths.
    pub bytes: Option<Vec<u8>>,

    /// Local BTF type ID for each function's first instruction.
    pub functions: BTreeMap<Address, u32>,

    /// Source of the instructions, for the messages of Linux.
    pub lines: Lines,

    /// Instruction patches at original section offsets, before code sharing.
    pub core: relocate::Patches,
}

impl Metadata {
    /// Linux wants to know the types of some maps, such as those that attach
    /// a value to a task and those with a timer in each value, and the types
    /// of objects that a program allocates. A program needs nothing else, so
    /// describe the rest as bytes.
    ///
    /// The types are complete afterwards.
    pub(super) fn describe(&mut self, parts: &mut Parts<'_>) -> Result<(), Error> {
        self.describe_parts(parts)?;
        match &mut self.bytes {
            Some(bytes) if REGISTERS_TYPEDEF => typedef_registers(bytes),
            _ => Ok(()),
        }
    }

    fn describe_parts(&mut self, parts: &mut Parts<'_>) -> Result<(), Error> {
        let mut wanted: Vec<(Layout, &Fields, &mut [u32; 2])> = Vec::new();
        for (name, map) in &mut parts.inventory.maps {
            let undescribed = parts.undescribed.contains(&name.as_str());
            if undescribed && map.layout.key_size != 4 {
                return Err(Error::Invalid("undescribed map key"));
            }
            if undescribed || !map.fields.is_empty() {
                wanted.push((map.layout, &map.fields, &mut map.types));
            }
            if let Some(inner) = map.inner.as_mut().filter(|map| !map.fields.is_empty()) {
                wanted.push((inner.layout, &inner.fields, &mut inner.types));
            }
        }
        let shapes = match parts.initial.get(SECTION) {
            Some(section) => objects::shapes(section)?,
            None => Shapes::default(),
        };
        if wanted.is_empty() && shapes.records.is_empty() {
            return Ok(());
        }
        let bytes = self.bytes.get_or_insert_with(empty);
        let header = word(bytes, 4)? as usize;
        let types_len = types_len(bytes)? as usize;
        let count = if types_len == 0 {
            0
        } else {
            Btf::parse(bytes)?.type_count()
        };
        let mut added = Added::new(count);
        added.objects(&shapes.by_name)?;
        for (layout, fields, types) in wanted {
            *types = [added.key(layout)?, added.value(layout.value_size, fields)?];
        }
        if let Some(section) = parts.initial.get_mut(SECTION) {
            for (at, name) in &shapes.records {
                let id = u64::from(added.structs[name]);
                section.to_mut()[*at..at + 8].copy_from_slice(&id.to_ne_bytes());
            }
        }
        added.append(bytes, header + types_len)
    }
}

/// Types behind those of an object, in the encoding of BTF: a word for the
/// name, one with the kind and a count, one with the size, and what the kind
/// needs.
struct Added {
    /// Types of the object and of [`Self::records`].
    count: usize,

    /// The encoded types.
    records: Vec<u32>,

    /// Index of a word in the records, and the name that belongs there.
    names: Vec<(usize, String)>,

    /// Types that several maps use, by name.
    shared: BTreeMap<&'static str, u32>,

    /// Structures behind pointers and of objects.
    structs: BTreeMap<Name, u32>,

    /// Index of the size of those whose members are not known.
    unsized_structs: BTreeMap<Name, usize>,

    /// Member name of each node of an object, by the object and the offset.
    nodes: BTreeMap<(Name, FieldKind), Vec<u32>>,
}

/// Kinds of types in their word.
const INTEGER: u32 = 1 << 24;
const POINTER: u32 = 2 << 24;
const ARRAY: u32 = 3 << 24;
const STRUCT: u32 = 4 << 24;
const DECLARATION_TAG: u32 = 17 << 24;
const TYPE_TAG: u32 = 18 << 24;
const TYPEDEF: u32 = 8 << 24;

/// A member of a structure whose type is not known yet.
enum Member<'a> {
    /// A part that belongs to Linux.
    Part(&'a Field),

    /// Data of this length.
    Data(u32),
}

impl Added {
    fn new(count: usize) -> Self {
        Self {
            count,
            records: Vec::new(),
            names: Vec::new(),
            shared: BTreeMap::new(),
            structs: BTreeMap::new(),
            unsized_structs: BTreeMap::new(),
            nodes: BTreeMap::new(),
        }
    }

    /// Put the types into this BTF, whose last type ends at `at`.
    fn append(self, bytes: &mut Vec<u8>, at: usize) -> Result<(), Error> {
        let len = word(bytes, 12)? as usize + self.records.len() * 4;
        let len = u32::try_from(len).map_err(|_| Error::Limit("BTF type bytes"))?;
        let records = self.records.iter();
        bytes.splice(at..at, records.flat_map(|word| word.to_ne_bytes()));
        bytes[12..16].copy_from_slice(&len.to_ne_bytes());
        bytes[16..20].copy_from_slice(&len.to_ne_bytes());
        let mut names = Names {
            bytes,
            added: BTreeMap::new(),
        };
        for (word, name) in self.names {
            names.set(at + word * 4, name)?;
        }
        Ok(())
    }

    /// Add one type and return its ID.
    fn push(&mut self, record: &[u32]) -> Result<u32, Error> {
        self.records.extend(record);
        self.count += 1;
        u32::try_from(self.count).map_err(|_| Error::Limit("BTF types"))
    }

    /// Add a type with a name.
    fn called(&mut self, name: impl Into<String>, record: &[u32]) -> Result<u32, Error> {
        self.names.push((self.records.len(), name.into()));
        self.push(record)
    }

    /// Add a type with a name, or find it.
    fn named(&mut self, name: &'static str, record: &[u32]) -> Result<u32, Error> {
        if let Some(&id) = self.shared.get(name) {
            return Ok(id);
        }
        let id = self.called(name, record)?;
        self.shared.insert(name, id);
        Ok(id)
    }

    fn int(&mut self) -> Result<u32, Error> {
        // The last word is `bits | encoding << 24`, where one is signed.
        self.named("int", &[0, INTEGER, 4, 32 | 1 << 24])
    }

    fn bytes(&mut self, len: u32) -> Result<u32, Error> {
        let index = self.int()?;
        let byte = self.named("unsigned_char", &[0, INTEGER, 1, 8])?;
        self.push(&[0, ARRAY, 0, byte, index, len])
    }

    /// An array has to have an integer as its key, and so do both storages of
    /// an attachment. A hash can have anything of the right size.
    fn key(&mut self, layout: Layout) -> Result<u32, Error> {
        match (layout.kind, layout.key_size) {
            (_, 4) => self.int(),
            (19 | 21, 8) => self.named("unsigned_long_long", &[0, INTEGER, 8, 64]),
            (_, len) => self.bytes(len),
        }
    }

    /// Add the types of all objects. They can refer to each other, so each
    /// has its ID before the types of the members follow.
    fn objects(&mut self, shapes: &BTreeMap<Name, Shape>) -> Result<(), Error> {
        let mut open = Vec::new();
        for (name, shape) in shapes {
            let fields = shape.fields.as_slice();
            let mut members = Vec::with_capacity(fields.len() * 2 + 1);
            let mut end = 0;
            for field in fields {
                if field.offset > end {
                    members.push((end, Member::Data(field.offset - end)));
                }
                members.push((field.offset, Member::Part(field)));
                end = field.offset + field.kind.size();
                if matches!(field.kind, FieldKind::ListNode | FieldKind::TreeNode) {
                    let nodes = self.nodes.entry((*name, field.kind)).or_default();
                    nodes.push(field.offset);
                }
            }
            if shape.size > end {
                members.push((end, Member::Data(shape.size - end)));
            }
            let start = self.records.len();
            #[allow(clippy::cast_possible_truncation, reason = "at most 23")]
            let mut record = vec![0, STRUCT | members.len() as u32, shape.size];
            for (i, (offset, _)) in members.iter().enumerate() {
                self.names.push((start + 3 + i * 3, format!("f{offset}")));
                record.extend([0, 0, offset * 8]);
            }
            let id = self.called(name.as_str(), &record)?;
            self.structs.insert(*name, id);
            open.push((start, id, members));
        }
        for (start, id, members) in open {
            for (i, (_, member)) in (0..).zip(&members) {
                let ty = match member {
                    Member::Part(field) => self.part(field)?,
                    Member::Data(len) => self.bytes(*len)?,
                };
                self.records[start + 4 + i as usize * 3] = ty;
                if let Member::Part(field) = member {
                    self.root(field, id, i)?;
                }
            }
        }
        Ok(())
    }

    /// The type of a part. Linux finds a timer or a lock by the name of its
    /// structure, and a pointer by a tag on what it points to.
    fn part(&mut self, field: &Field) -> Result<u32, Error> {
        let name = field.kind.name();
        if !field.kind.is_pointer() {
            return self.named(name, &[0, STRUCT, field.kind.size()]);
        }
        let target = if let Some(&id) = self.structs.get(&field.target) {
            id
        } else {
            // One of the kernel, which Linux finds by its name, or a type
            // that no program allocates.
            let size = self.records.len() + 2;
            let id = self.called(field.target.as_str(), &[0, STRUCT, 0])?;
            self.structs.insert(field.target, id);
            self.unsized_structs.insert(field.target, size);
            id
        };

        // Only memory of a process has a size here, which Linux needs.
        if let Some(&size) = self.unsized_structs.get(&field.target) {
            self.records[size] = self.records[size].max(field.detail);
        }
        let tag = self.called(name, &[0, TYPE_TAG, target])?;
        self.push(&[0, POINTER, tag])
    }

    /// Member name of the node that a list or a tree uses. `None` for a type
    /// that no program uses in a list or tree.
    fn node(&self, field: &Field) -> Result<Option<u32>, Error> {
        if !self.structs.contains_key(&field.target) {
            return Ok(None);
        }
        let kind = match field.kind {
            FieldKind::List => FieldKind::ListNode,
            _ => FieldKind::TreeNode,
        };
        let nodes = self.nodes.get(&(field.target, kind));
        let nodes = nodes.map_or(&[][..], Vec::as_slice);
        let node = match nodes {
            &[only] if field.detail == u32::MAX => Some(only),
            _ => nodes.iter().copied().find(|&node| node == field.detail),
        };
        node.map(Some)
            .ok_or(Error::Invalid("list or tree of objects without its node"))
    }

    /// Tell Linux what a list or a tree contains, with a tag on that member
    /// of a structure.
    fn root(&mut self, field: &Field, ty: u32, member: u32) -> Result<(), Error> {
        if !field.kind.is_root() {
            return Ok(());
        }
        if let Some(node) = self.node(field)? {
            let tag = format!("contains:{}:f{node}", field.target.as_str());
            self.called(tag, &[0, DECLARATION_TAG, ty, member])?;
        }
        Ok(())
    }

    /// The type of a map value. Members in between do not have to be there.
    ///
    /// Leave out a list or tree of objects that no program uses. Linux wants
    /// to know the type of its objects, and the object file does not have it.
    fn value(&mut self, len: u32, fields: &Fields) -> Result<u32, Error> {
        if fields.is_empty() {
            return self.bytes(len);
        }
        let mut used = Vec::with_capacity(fields.as_slice().len());
        for field in fields.as_slice() {
            if !field.kind.is_root() || self.node(field)?.is_some() {
                used.push(field);
            }
        }
        let mut members = Vec::with_capacity(3 + used.len() * 3);
        #[allow(clippy::cast_possible_truncation, reason = "at most eleven")]
        members.extend([0, STRUCT | used.len() as u32, len]);
        for field in &used {
            let ty = self.part(field)?;
            let bits = field.offset.checked_mul(8);
            members.extend([0, ty, bits.ok_or(Error::Limit("map value size"))?]);
        }
        let id = self.push(&members)?;
        for (i, field) in (0..).zip(used) {
            self.root(field, id, i)?;
        }
        Ok(id)
    }
}

/// Type information without any types.
fn empty() -> Vec<u8> {
    let mut bytes = Vec::with_capacity(25);
    bytes.extend(0xeb9fu16.to_ne_bytes());
    bytes.extend([1, 0]);
    bytes.extend(
        [24, 0, 0, 0, 1u32]
            .iter()
            .flat_map(|word| word.to_ne_bytes()),
    );
    bytes.push(0);
    bytes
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
/// refused byte. Names of 128 bytes or more are refused before Linux 6.1.
/// The same goes for a type that LLVM only mentions.
fn normalize_names(names: &mut Names<'_>, btf: &Btf<'_>, base: usize) -> Result<(), Error> {
    let renamed = |d: &Definition<'_>| {
        matches!(
            d.kind(),
            Kind::Function | Kind::ForwardStruct | Kind::ForwardUnion
        )
    };
    for function in btf.definitions().filter(renamed) {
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

/// Structure behind `bpf_user_pt_regs_t` in the kernel of this processor, as
/// far as it was compared with Linux. See [`REGISTERS_TYPEDEF`] for the others.
pub(crate) const REGISTERS: &str = if cfg!(any(
    target_arch = "aarch64",
    target_arch = "loongarch64",
    target_arch = "powerpc",
    target_arch = "powerpc64"
)) {
    "user_pt_regs"
} else if cfg!(target_arch = "riscv64") {
    "user_regs_struct"
} else {
    "pt_regs"
};

/// Whether Linux recognizes the context of a probe only by the name of the
/// typedef. The structure behind it has no name on s390x. Where it has one,
/// that is the better choice, since Linux 6.6 does not look at the typedef.
const REGISTERS_TYPEDEF: bool = !cfg!(any(
    target_arch = "x86",
    target_arch = "x86_64",
    target_arch = "aarch64",
    target_arch = "arm",
    target_arch = "loongarch64",
    target_arch = "mips64",
    target_arch = "powerpc",
    target_arch = "powerpc64",
    target_arch = "riscv64"
));

/// Give the context of a probe the name that Linux knows. A program of this
/// crate runs on every processor and declares it as `pt_regs`, without fields.
/// Linux compares only the name, and refuses to replace a function when it
/// does not recognize the context.
fn name_registers(
    names: &mut Names<'_>,
    btf: &Btf<'_>,
    base: usize,
    known: &str,
) -> Result<(), Error> {
    if known == "pt_regs" {
        return Ok(());
    }
    for definition in btf.definitions() {
        if is_context(&definition)? {
            names.set(base + definition.type_offset() as usize, known.into())?;
        }
    }
    Ok(())
}

/// Put the typedef `bpf_user_pt_regs_t` between the context of a probe and the
/// pointers to it. Run this last, since it moves the names.
fn typedef_registers(bytes: &mut Vec<u8>) -> Result<(), Error> {
    let btf = Btf::parse(bytes)?;
    let mut added = Added::new(btf.type_count());
    let base = word(bytes, 4)? as usize + word(bytes, 8)? as usize;
    let end = base + word(bytes, 12)? as usize;
    let mut pointers = Vec::new();
    for pointer in btf.definitions().filter(|d| d.kind() == Kind::Pointer) {
        // The last of three words is the type behind the pointer.
        let at = base + pointer.type_offset() as usize + 8;
        let id = word(bytes, at)?;
        let registers = id != 0 && is_context(&btf.definition_by_id(id)?)?;
        if registers {
            pointers.push((at, id));
        }
    }
    let mut known = BTreeMap::new();
    for (at, id) in pointers {
        let id = if let Some(&typedef) = known.get(&id) {
            typedef
        } else {
            let typedef = added.called("bpf_user_pt_regs_t", &[0, TYPEDEF, id])?;
            known.insert(id, typedef);
            typedef
        };
        bytes[at..at + 4].copy_from_slice(&id.to_ne_bytes());
    }
    if known.is_empty() {
        return Ok(());
    }
    added.append(bytes, end)
}

/// Is this the context of a probe as this crate declares it?
fn is_context(definition: &Definition<'_>) -> Result<bool, Error> {
    if definition.kind() != Kind::Struct {
        return Ok(false);
    }
    let ours = definition.ty()?.aggregate();
    Ok(ours.is_some_and(|ours| ours.size_bytes() == 0 && ours.name() == b"pt_regs"))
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
    normalize_names(&mut names, btf, base)?;
    name_registers(&mut names, btf, base, REGISTERS)?;
    let mut emptied = None;
    for section in btf.data_sections() {
        let name = identifier(btf, section.name_offset())?;
        if name == EXTERNALS {
            let start = base + section.type_offset() as usize;
            if emptied.replace(start).is_some() {
                return Err(Error::Invalid("two lists of externals"));
            }
            define_externals(&mut bytes, btf, base, start)?;
            continue;
        }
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
        make_static(elf, btf, base, parts, &mut metadata)?;
    }

    // Every position before this is one in the original bytes.
    if let (Some(bytes), Some(start)) = (&mut metadata.bytes, emptied) {
        remove_entries(bytes, start)?;
    }
    Ok(metadata)
}

/// Bytes of all types, in the layout that all compilers use: the types come
/// first, and the names directly after them.
fn types_len(bytes: &[u8]) -> Result<u32, Error> {
    let len = word(bytes, 12)?;
    if word(bytes, 8)? != 0 || word(bytes, 16)? != len {
        return Err(Error::Unsupported("BTF section layout".into()));
    }
    Ok(len)
}

/// Section in the type information of a C object for the functions and
/// variables of the kernel that it uses. The file has no such section.
const EXTERNALS: &str = ".ksyms";

/// Describe what [`EXTERNALS`] lists as if the object defined it, because
/// Linux takes no other declarations. `start` is the position of the list. It
/// becomes the type of all these variables, see [`remove_entries`].
fn define_externals(
    bytes: &mut [u8],
    btf: &Btf<'_>,
    base: usize,
    start: usize,
) -> Result<(), Error> {
    const GLOBAL: u32 = 1;
    let list = btf
        .definitions()
        .find(|d| base + d.type_offset() as usize == start)
        .ok_or(Error::Invalid("list of externals"))?
        .id();
    let count = word(bytes, start + 4)? & 0xffff;
    for i in 0..count as usize {
        let id = word(bytes, start + 12 + i * 12)?;
        let external = btf.definition_by_id(id)?;
        let at = base + external.type_offset() as usize;
        match external.kind() {
            Kind::Function => {
                let info = word(bytes, at + 4)? & 0xffff_0000 | GLOBAL;
                bytes[at + 4..at + 8].copy_from_slice(&info.to_ne_bytes());
            }
            Kind::Variable => {
                bytes[at + 8..at + 12].copy_from_slice(&list.to_ne_bytes());
                bytes[at + 12..at + 16].copy_from_slice(&GLOBAL.to_ne_bytes());
            }
            _ => return Err(Error::Invalid("external of another kind")),
        }
    }
    Ok(())
}

/// Turn the data section at this position into a `void *`, which keeps the
/// numbers of all types behind it.
fn remove_entries(bytes: &mut Vec<u8>, start: usize) -> Result<(), Error> {
    let len = (word(bytes, start + 4)? & 0xffff) * 12;

    // The length of the types is also the position of the names after them.
    let less = types_len(bytes)? - len;
    for at in [12, 16] {
        bytes[at..at + 4].copy_from_slice(&less.to_ne_bytes());
    }
    let entries = start + 12;
    bytes.drain(entries..entries + len as usize);
    let pointer = [0, POINTER, 0].map(u32::to_ne_bytes);
    bytes[start..entries].copy_from_slice(pointer.as_flattened());
    Ok(())
}

/// Describe each function whose symbol is local or hidden as static, but not
/// the start of a program. LLVM can make a function local after rustc
/// described it as global, as it does with `memcmp`, and C authors hide one
/// for this very purpose. Linux checks a global function apart from its
/// callers, and then refuses arguments that point to constants.
fn make_static(
    elf: &Elf<'_>,
    btf: &Btf<'_>,
    base: usize,
    parts: &Parts<'_>,
    metadata: &mut Metadata,
) -> Result<(), Error> {
    let Some(bytes) = &mut metadata.bytes else {
        return Ok(());
    };
    for symbol in elf.symbols() {
        if symbol.kind() != SymbolKind::Text || symbol.scope() == SymbolScope::Dynamic {
            continue;
        }
        let Some(SectionIndex(section)) = symbol.section_index() else {
            continue;
        };
        let offset = u32::try_from(symbol.address()).map_err(|_| Error::Limit("section size"))?;
        let address = (section, offset);
        let Some(&id) = metadata.functions.get(&address) else {
            continue;
        };
        if parts.entries.values().any(|&entry| entry == address) {
            continue;
        }
        let function = btf.definition_by_id(id)?;
        if function.kind() == Kind::Function {
            // The low half of the second word is the linkage, zero for static.
            let at = base + function.type_offset() as usize + 4;
            let info = word(bytes, at)? & 0xffff_0000;
            bytes[at..at + 4].copy_from_slice(&info.to_ne_bytes());
        }
    }
    Ok(())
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
    let lines = region(16)?;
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
    let strings = word(metadata.bytes.as_deref().unwrap_or_default(), 20)?;
    metadata.lines = source_lines(lines, btf, parts, strings)?;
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

/// Read which source each instruction comes from. `strings` is the size of all
/// names. Skip sections that hold no functions of ours.
fn source_lines(
    mut entries: &[u8],
    btf: &Btf<'_>,
    parts: &Parts<'_>,
    strings: u32,
) -> Result<Lines, Error> {
    let mut lines = Lines::new();
    if entries.is_empty() {
        return Ok(lines);
    }

    // Like Linux, take records with more fields than these four.
    let width = word(entries, 0)? as usize;
    if width < 16 || width % 4 != 0 {
        return Err(Error::Invalid("line info width"));
    }
    entries = &entries[4..];
    while !entries.is_empty() {
        let section = parts.sections.get(identifier(btf, word(entries, 0)?)?);
        let count = word(entries, 4)?;
        entries = &entries[8..];
        for _ in 0..count {
            let offset = word(entries, 0)?;
            let source = [word(entries, 4)?, word(entries, 8)?, word(entries, 12)?];
            if offset % 8 != 0 || source[0] >= strings || source[1] >= strings {
                return Err(Error::Invalid("line info"));
            }
            if let Some(&id) = section {
                lines.insert((id, offset), source);
            }
            entries = entries.get(width..).ok_or(Error::Invalid("line info"))?;
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Plain;
    use crate::fields::{Monotonic, NAME_WORDS, SpinLock, Timer};
    use crate::image::{Inner, Map, MapSection, fields_of, follows_addresses};
    use crate::objects::{ListNode, TreeNode};
    use crate::producer::object::Object as Record;
    use object::{Architecture, BinaryFormat, Endianness, SymbolFlags, write};

    /// Declarations of two maps that Linux wants described.
    fn parts(key_size: u32) -> Parts<'static> {
        let mut parts = Parts {
            undescribed: vec!["FIRST", "SECOND"],
            ..Parts::default()
        };
        for (name, value_size) in [("FIRST", 8), ("SECOND", 24)] {
            let layout = Layout {
                kind: 29,
                key_size,
                value_size,
                max_entries: 0,
                flags: 1,
            };
            let map = Map::new(layout, MapSection::Maps);
            parts.inventory.maps.insert(name.into(), map);
        }
        parts
    }

    fn check(metadata: &Metadata, parts: &Parts<'_>, before: u32) {
        let btf = Btf::parse(metadata.bytes.as_ref().unwrap()).unwrap();
        assert_eq!(btf.type_count(), before as usize + 4);
        for (name, size, id) in [("FIRST", 8, 3), ("SECOND", 24, 4)] {
            let [key, value] = parts.inventory.maps[name].types;
            assert_eq!([key, value], [before + 1, before + id]);
            let (item, count) = btf.type_by_id(value).unwrap().array().unwrap();
            assert_eq!((item.size_bytes().unwrap(), count), (1, size));
            assert_eq!(btf.type_by_id(key).unwrap().size_bytes().unwrap(), 4);
        }
    }

    #[test]
    fn lines_belong_to_instructions_of_known_sections() {
        let mut described = Metadata::default();
        described.describe(&mut parts(4)).unwrap();
        let bytes = described.bytes.unwrap();
        let btf = Btf::parse(&bytes).unwrap();
        let strings = word(&bytes, 20).unwrap();
        let names = &bytes[bytes.len() - strings as usize..];
        let name = names.iter().position(|&b| b != 0).unwrap();
        let section = identifier(&btf, u32::try_from(name).unwrap()).unwrap();
        let mut known = Parts::default();
        known.sections.insert(section, 5);

        let read = |words: &[u32], parts: &Parts<'_>| {
            let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_ne_bytes()).collect();
            source_lines(&bytes, &btf, parts, strings)
        };
        let name = u32::try_from(name).unwrap();
        let two = [16, name, 2, 0, 1, 0, 1025, 8, 1, 1, 2050];
        let lines = read(&two, &known).unwrap();
        let expected = [((5, 0), [1, 0, 1025]), ((5, 8), [1, 1, 2050])];
        assert_eq!(lines, Lines::from(expected));
        assert!(read(&two, &Parts::default()).unwrap().is_empty());
        assert!(read(&[], &known).unwrap().is_empty());

        let wide = [20, name, 2, 0, 1, 0, 1025, 9, 8, 1, 1, 2050, 9];
        assert_eq!(read(&wide, &known).unwrap(), lines);
        assert!(read(&wide[..12], &known).is_err());

        // Cut short, a bad width, half an instruction, unknown names.
        assert!(read(&two[..10], &known).is_err());
        for (at, value) in [(0, 12), (0, 18), (3, 4), (4, strings), (5, strings)] {
            let mut wrong = two;
            wrong[at] = value;
            assert!(read(&wrong, &known).is_err(), "{at}");
        }
    }

    #[test]
    fn undescribed_maps_get_types_behind_those_of_the_object() {
        let mut metadata = Metadata::default();
        let mut first = parts(4);
        metadata.describe(&mut first).unwrap();
        check(&metadata, &first, 0);

        // Once more, now with types that are already there.
        let mut second = parts(4);
        metadata.describe(&mut second).unwrap();
        check(&metadata, &second, 4);
    }

    #[test]
    fn a_probe_context_gets_the_name_of_the_processor() {
        // The context has no fields. Anything else keeps its name.
        let names = b"\0pt_regs\0xdp_md\0";
        let types = [[1, 4 << 24, 0], [1, 4 << 24, 8], [9, 4 << 24, 0]].concat();
        let mut bytes = [0xeb9f_u16.to_ne_bytes(), [1, 0]].concat();
        for word in [24, 0, 36, 36, 16].into_iter().chain(types) {
            bytes.extend(u32::to_ne_bytes(word));
        }
        bytes.extend(names);
        let original = bytes.clone();
        let btf = Btf::parse(&original).unwrap();
        let mut names = Names {
            bytes: &mut bytes,
            added: BTreeMap::new(),
        };
        name_registers(&mut names, &btf, 24, "user_pt_regs").unwrap();
        let btf = Btf::parse(&bytes).unwrap();
        let names = btf.definitions().map(Definition::name_offset);
        let names: Vec<_> = names.map(|at| btf.identifier_at(at).unwrap()).collect();
        assert_eq!(names, [&b"user_pt_regs"[..], b"pt_regs", b"xdp_md"]);
    }

    #[test]
    fn a_typedef_stands_between_pointers_and_a_probe_context() {
        // The context, two pointers to it, another structure and one to that.
        let names = b"\0pt_regs\0xdp_md\0";
        let types = [
            [1, STRUCT, 0],
            [0, POINTER, 1],
            [0, POINTER, 1],
            [9, STRUCT, 0],
            [0, POINTER, 4],
        ]
        .concat();
        let mut bytes = [0xeb9f_u16.to_ne_bytes(), [1, 0]].concat();
        for word in [24, 0, 60, 60, 16].into_iter().chain(types) {
            bytes.extend(u32::to_ne_bytes(word));
        }
        bytes.extend(names);
        typedef_registers(&mut bytes).unwrap();

        let btf = Btf::parse(&bytes).unwrap();
        assert_eq!(btf.type_count(), 6);
        let target = |id: u32| word(&bytes, 24 + 12 * (id as usize - 1) + 8).unwrap();
        assert_eq!([2, 3, 5, 6].map(target), [6, 6, 4, 1]);
        let typedef = btf.definition_by_id(6).unwrap();
        assert_eq!(typedef.kind(), Kind::Typedef);
        let name = btf.identifier_at(typedef.name_offset()).unwrap();
        assert_eq!(name, b"bpf_user_pt_regs_t");

        // An object without probes stays as it is.
        let mut other = bytes.clone();
        for pointer in [2, 3] {
            let at = 24 + 12 * (pointer - 1) + 8;
            other[at..at + 4].copy_from_slice(&u32::to_ne_bytes(4));
        }
        let before = other.clone();
        typedef_registers(&mut other).unwrap();
        assert!(other == before);
    }

    /// The names and offsets that Linux looks for in a type.
    fn special(btf: &Btf<'_>, id: u32) -> Vec<(FieldKind, u32)> {
        fields_of(btf, id)
            .unwrap()
            .as_slice()
            .iter()
            .map(|field| (field.kind, field.offset))
            .collect()
    }

    #[test]
    fn timers_and_locks_are_members_with_the_names_that_linux_knows() {
        let fields = Fields::NONE
            .with(8, Timer::<Monotonic>::FIELDS)
            .with(28, SpinLock::FIELDS);
        let layout = |kind, key_size| Layout {
            kind,
            key_size,
            value_size: 32,
            max_entries: 1,
            flags: 0,
        };
        let mut parts = Parts::default();
        let maps = &mut parts.inventory.maps;
        let mut hash = Map::new(layout(1, 16), MapSection::Maps);
        hash.fields = fields;
        maps.insert("A".into(), hash);
        let mut outer = Map::new(layout(12, 4), MapSection::Maps);
        outer.inner = Some(Inner {
            layout: layout(2, 4),
            types: [0; 2],
            extra: 0,
            numa_node: 0,
            fields,
        });
        maps.insert("B".into(), outer);
        let mut attached = Map::new(layout(19, 8), MapSection::Maps);
        attached.fields = Fields::NONE.with(0, SpinLock::FIELDS);
        maps.insert("C".into(), attached);
        maps.insert("D".into(), Map::new(layout(1, 4), MapSection::Maps));

        let mut metadata = Metadata::default();
        metadata.describe(&mut parts).unwrap();
        let btf = Btf::parse(metadata.bytes.as_ref().unwrap()).unwrap();
        let maps = &parts.inventory.maps;
        let inner = maps["B"].inner.unwrap();
        let size = |id| btf.type_by_id(id).unwrap().size_bytes().unwrap();
        for ([key, value], bytes, count) in [
            (maps["A"].types, 16, 2),
            (inner.types, 4, 2),
            (maps["C"].types, 8, 1),
        ] {
            assert_eq!((size(key), size(value)), (bytes, 32));
            assert_eq!(special(&btf, value).len(), count);
        }
        assert_eq!(
            special(&btf, maps["A"].types[1]),
            [(FieldKind::Timer, 8), (FieldKind::SpinLock, 28)]
        );
        for name in ["B", "D"] {
            assert_eq!(maps[name].types, [0; 2], "{name}");
        }
    }

    /// The record of a type, as an object file has it.
    fn record(name: Name, size: usize, fields: &Fields) -> Vec<u8> {
        macro_rules! of_length {
            ($($words:literal)*) => {
                match fields.words() {
                    $($words => Record::<{ NAME_WORDS + $words }>::describe(name, size, fields).to_bytes(),)*
                    other => panic!("{other} words"),
                }
            };
        }
        of_length!(3 5 18 20)
    }

    /// Every tag on a member: its text, the type it is in and the member.
    fn tags(bytes: &[u8]) -> Vec<(String, u32, u32)> {
        let btf = Btf::parse(bytes).unwrap();
        let types = word(bytes, 4).unwrap() as usize;
        let tags = btf.definitions();
        let tags = tags.filter(|tag| tag.kind() == Kind::DeclarationTag);
        let mut found = Vec::new();
        for tag in tags {
            let name = btf.identifier_at(tag.name_offset()).unwrap();
            let name = str::from_utf8(name).unwrap();
            let member = word(bytes, types + tag.type_offset() as usize + 12).unwrap();
            found.push((name.into(), tag.target_id().unwrap(), member));
        }
        found
    }

    #[test]
    fn objects_can_refer_to_each_other_and_unused_ones_are_left_out() {
        let (group, job, other) = (
            Name::kernel("Group"),
            Name::kernel("Job"),
            Name::kernel("Other"),
        );
        let list = |target, node| Fields::to(FieldKind::List, target, node);
        let kept = |target| Fields::to(FieldKind::Kept, target, 0);

        // A group has jobs, and a job points back to a group. `Group` comes
        // first, so its list names a type that has no ID yet.
        let groups = Fields::NONE
            .with(8, list(job, 32))
            .with(24, SpinLock::FIELDS);
        let jobs = Fields::NONE
            .with(8, ListNode::FIELDS)
            .with(32, ListNode::FIELDS)
            .with(56, kept(group));
        let section = [record(group, 32, &groups), record(job, 72, &jobs)].concat();

        let value = Fields::NONE
            .with(0, list(other, u32::MAX))
            .with(16, list(job, 8))
            .with(32, SpinLock::FIELDS)
            .with(40, kept(Name::kernel("task_struct")));
        let layout = Layout {
            kind: 1,
            key_size: 4,
            value_size: 48,
            max_entries: 1,
            flags: 0,
        };
        let mut map = Map::new(layout, MapSection::Maps);
        map.fields = value;
        let mut parts = Parts::default();
        parts.inventory.maps.insert("A".into(), map);
        parts.initial.insert(SECTION.into(), section.into());
        let mut metadata = Metadata::default();
        metadata.describe(&mut parts).unwrap();

        // The records have the IDs now.
        let btf = Btf::parse(metadata.bytes.as_ref().unwrap()).unwrap();
        let section = &parts.initial[SECTION];
        let id = |at: usize| u64::from_ne_bytes(section[at..at + 8].try_into().unwrap());
        let ids =
            [id(0), id(record(group, 32, &groups).len())].map(|id| u32::try_from(id).unwrap());
        for (id, name, size) in [(ids[0], "Group", 32), (ids[1], "Job", 72)] {
            let ty = btf.type_by_id(id).unwrap();
            assert_eq!(ty.aggregate().unwrap().name(), name.as_bytes());
            assert_eq!(ty.size_bytes().unwrap(), size);
        }

        // Members without a hole, and one tag for each list.
        let offsets = |id| {
            let members = btf.type_by_id(id).unwrap().aggregate().unwrap().members();
            let offsets = members.map(|member| member.unwrap().byte_offset().unwrap());
            offsets.collect::<Vec<_>>()
        };
        assert_eq!(offsets(ids[0]), [0, 8, 24, 28]);
        assert_eq!(offsets(ids[1]), [0, 8, 32, 56, 64]);
        let value = parts.inventory.maps["A"].types[1];
        assert_eq!(offsets(value), [16, 32, 40], "`Other` has no record");
        assert_eq!(
            tags(metadata.bytes.as_ref().unwrap()),
            [
                ("contains:Job:f32".into(), ids[0], 1),
                ("contains:Job:f8".into(), value, 0),
            ]
        );

        // The description can be read again, with the target of the pointer.
        let read = fields_of(&btf, value).unwrap();
        let pointer = read.as_slice()[2];
        assert_eq!(
            (pointer.offset, pointer.kind, pointer.target),
            (40, FieldKind::Kept, Name::kernel("task_struct"))
        );
        let read = fields_of(&btf, ids[1]).unwrap();
        assert_eq!(read.as_slice()[2].target, group);
    }

    /// Describe one array with these parts, and find the type of its value.
    fn describe_value(fields: &Fields, value_size: u32) -> (Vec<u8>, u32) {
        let layout = Layout {
            kind: 2,
            key_size: 4,
            value_size,
            max_entries: 1,
            flags: 0,
        };
        let mut map = Map::new(layout, MapSection::Maps);
        map.fields = *fields;
        let mut parts = Parts::default();
        parts.inventory.maps.insert("A".into(), map);
        let mut metadata = Metadata::default();
        metadata.describe(&mut parts).unwrap();
        let value = parts.inventory.maps["A"].types[1];
        (metadata.bytes.unwrap(), value)
    }

    #[cfg(feature = "loader")]
    #[test]
    fn a_map_without_an_unused_list_still_matches_its_declaration() {
        let list = Fields::to(FieldKind::List, Name::kernel("Job"), u32::MAX);
        let declared = Fields::NONE.with(0, list).with(16, SpinLock::FIELDS);
        let (bytes, value) = describe_value(&declared, 24);
        let actual = fields_of(&Btf::parse(&bytes).unwrap(), value).unwrap();
        assert!(actual.matches(&declared));
        assert!(!declared.matches(&actual), "a list that nobody declared");
        assert!(!Fields::NONE.matches(&declared), "the lock is not optional");
    }

    #[test]
    fn memory_of_a_process_has_a_size_even_if_a_pointer_named_it_first() {
        let counts = Name::kernel("Counts");
        let page = Fields::to(FieldKind::UserPage, counts, 16);
        for (page_at, kept_at) in [(8, 0), (0, 8)] {
            let mut parts = [
                (page_at, page),
                (kept_at, Fields::to(FieldKind::Kept, counts, 0)),
            ];
            parts.sort_by_key(|&(at, _)| at);
            let fields = parts
                .iter()
                .fold(Fields::NONE, |all, &(at, part)| all.with(at, part));
            let (bytes, value) = describe_value(&fields, 16);
            let read = fields_of(&Btf::parse(&bytes).unwrap(), value).unwrap();
            assert_eq!(read, fields);
        }
    }

    #[test]
    fn an_address_is_found_wherever_linux_finds_it() {
        const VOLATILE: u32 = 9 << 24;
        let mut added = Added::new(0);
        let target = added.called("Counts", &[0, STRUCT, 16]).unwrap();
        let tag = added.called("uptr", &[0, TYPE_TAG, target]).unwrap();
        let other = added.called("kptr", &[0, TYPE_TAG, tag]).unwrap();
        let hidden = added.push(&[0, VOLATILE, other]).unwrap();
        let direct = added.push(&[0, POINTER, tag]).unwrap();
        let behind = added.push(&[0, POINTER, hidden]).unwrap();
        let plain = added.push(&[0, POINTER, target]).unwrap();
        let far = added.push(&[0, POINTER, direct]).unwrap();
        let volatile = added.push(&[0, VOLATILE, direct]).unwrap();
        let mut around = |id| {
            added
                .called("around", &[0, STRUCT | 1, 8, 0, id, 0])
                .unwrap()
        };
        let once = around(direct);
        let [behind, volatile, plain, far] = [behind, volatile, plain, far].map(&mut around);
        let twice = around(once);
        let index = added.int().unwrap();
        let array = added.push(&[0, ARRAY, 0, once, index, 2]).unwrap();
        let mut bytes = empty();
        added.append(&mut bytes, 24).unwrap();
        let btf = Btf::parse(&bytes).unwrap();
        for id in [once, twice, array, behind, volatile] {
            assert!(follows_addresses(&btf, id), "{id}");
        }
        for id in [0, index, plain, far] {
            assert!(!follows_addresses(&btf, id), "{id}");
        }
        assert!(follows_addresses(&btf, 999), "a type that is not there");
    }

    #[test]
    fn a_list_needs_a_node_that_the_object_has() {
        for (fields, node, good) in [
            (ListNode::FIELDS, u32::MAX, true),
            (ListNode::FIELDS, 0, true),
            (ListNode::FIELDS, 8, false),
            (TreeNode::FIELDS, u32::MAX, false),
            (ListNode::FIELDS.with(24, ListNode::FIELDS), u32::MAX, false),
        ] {
            let job = Name::kernel("Job");
            let list = Fields::to(FieldKind::List, job, node);
            let layout = Layout {
                kind: 2,
                key_size: 4,
                value_size: 24,
                max_entries: 1,
                flags: 0,
            };
            let mut map = Map::new(layout, MapSection::Maps);
            map.fields = Fields::NONE.with(0, list).with(16, SpinLock::FIELDS);
            let mut parts = Parts::default();
            parts.inventory.maps.insert("A".into(), map);
            parts
                .initial
                .insert(SECTION.into(), record(job, 48, &fields).into());
            let described = Metadata::default().describe(&mut parts);
            assert_eq!(described.is_ok(), good, "{fields:?} {node}");
        }
    }

    #[test]
    fn local_and_hidden_functions_become_static_but_not_programs() {
        const FUNCTION: u32 = 12 << 24;
        const PROTOTYPE: u32 = 13 << 24;
        const GLOBAL: u32 = 1;
        let mut added = Added::new(0);
        let prototype = added.push(&[0, PROTOTYPE, 0]).unwrap();
        let mut elf =
            write::Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
        let text = elf.add_section(Vec::new(), b".text".to_vec(), object::SectionKind::Text);
        elf.append_section_data(text, &[0; 32], 8);
        let mut functions = Vec::new();
        for (value, name, scope) in [
            (0, "memcmp", SymbolScope::Compilation),
            (8, "shared", SymbolScope::Dynamic),
            (16, "hidden", SymbolScope::Linkage),
            (24, "entry", SymbolScope::Linkage),
        ] {
            elf.add_symbol(write::Symbol {
                name: name.into(),
                value,
                size: 8,
                kind: SymbolKind::Text,
                scope,
                weak: false,
                section: write::SymbolSection::Section(text),
                flags: SymbolFlags::None,
            });
            functions.push(
                added
                    .called(name, &[0, FUNCTION | GLOBAL, prototype])
                    .unwrap(),
            );
        }
        let mut bytes = empty();
        added.append(&mut bytes, 24).unwrap();
        let before = bytes.clone();
        let elf = elf.write().unwrap();
        let elf = Elf::parse(&*elf).unwrap();
        let section = elf.section_by_name(".text").unwrap().index().0;
        let addresses = [0, 8, 16, 24].into_iter().map(|offset| (section, offset));
        let mut parts = Parts::default();
        parts.entries.insert("entry", (section, 24));
        let mut metadata = Metadata {
            bytes: Some(bytes),
            functions: addresses.zip(functions.iter().copied()).collect(),
            ..Metadata::default()
        };
        let btf = Btf::parse(&before).unwrap();
        make_static(&elf, &btf, 24, &parts, &mut metadata).unwrap();

        let after = metadata.bytes.unwrap();
        let info = |id| {
            let at = btf.definition_by_id(id).unwrap().type_offset() as usize;
            word(&after, 24 + at + 4).unwrap()
        };
        let shared = FUNCTION | GLOBAL;
        let found: Vec<u32> = functions.iter().copied().map(info).collect();
        assert_eq!(found, [FUNCTION, shared, FUNCTION, shared]);
        let changed = before.iter().zip(&after).filter(|(old, new)| old != new);
        assert_eq!(changed.count(), 2);
    }

    #[test]
    fn nothing_is_added_without_need_and_other_keys_are_refused() {
        let mut metadata = Metadata::default();
        metadata.describe(&mut Parts::default()).unwrap();
        assert_eq!(metadata.bytes, None);
        assert!(metadata.describe(&mut parts(8)).is_err());
    }
}
