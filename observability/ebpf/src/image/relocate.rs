//! Resolve .BTF.ext CO-RE records without mutating the ELF or opening
//! descriptors. Addresses stay section-relative until the ordinary linker
//! copies each reachable body. See Linux BPF LLVM relocations, CO-RE.
//! <https://docs.kernel.org/bpf/llvm_reloc.html#co-re-relocations>

use std::collections::BTreeMap;

use btf::{Btf, Definition};

use super::Error;
use super::declarations::{Address, Parts};
use super::metadata::{identifier, word};

mod access;
mod compare;
mod patch;

use access::Query;
pub(in crate::image) use compare::essential;
use compare::{Budget, Comparison, Mode, name};
use patch::Patch;
pub(super) use patch::Patched;

/// Linux `bpf_core_relo_kind`. The discriminants are the UAPI values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
#[non_exhaustive]
pub enum CoreKind {
    /// Byte offset of a member, array element or bitfield storage.
    FieldByteOffset = 0,

    /// Size of the selected object or bitfield storage.
    FieldByteSize = 1,

    /// One when the named path is available.
    FieldExists = 2,

    /// One for a signed integer or signed enum.
    FieldSigned = 3,

    /// Shift a loaded value left before extracting a bitfield.
    FieldLeftShift = 4,

    /// Shift right after the left shift, arithmetically for signed fields.
    FieldRightShift = 5,

    /// Original type ID in the producer's type table.
    TypeIdLocal = 6,

    /// Matching declaration ID in the target's type table.
    TypeIdTarget = 7,

    /// One for a compatible target type.
    TypeExists = 8,

    /// Size of the matched target type.
    TypeSize = 9,

    /// One if the target enum contains this symbolic constant.
    EnumValueExists = 10,

    /// Integer bits of the named constant in the target enum.
    EnumValue = 11,

    /// One if the target also satisfies structural type matching.
    TypeMatches = 12,
}

impl CoreKind {
    fn decode(n: u32) -> Result<Self, Error> {
        use CoreKind as K;
        Ok(match n {
            0 => K::FieldByteOffset,
            1 => K::FieldByteSize,
            2 => K::FieldExists,
            3 => K::FieldSigned,
            4 => K::FieldLeftShift,
            5 => K::FieldRightShift,
            6 => K::TypeIdLocal,
            7 => K::TypeIdTarget,
            8 => K::TypeExists,
            9 => K::TypeSize,
            10 => K::EnumValueExists,
            11 => K::EnumValue,
            12 => K::TypeMatches,
            _ => return Err(Error::Unsupported(format!("CO-RE kind {n}"))),
        })
    }

    fn absent_is_zero(self) -> bool {
        matches!(
            self,
            Self::FieldExists
                | Self::TypeIdTarget
                | Self::TypeExists
                | Self::TypeSize
                | Self::EnumValueExists
                | Self::TypeMatches
        )
    }
}

/// One result in a linked entry. Inspect before loading to enforce a
/// deployment policy on missing optional fields or enum constants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct CoreRelocation {
    /// Eight-byte slot index in [`super::Program::instructions`].
    pub instruction: u32,

    /// Original declaration ID in the object's BTF.
    pub type_id: u32,

    /// Meaning of the patched operand.
    pub kind: CoreKind,

    /// Unsigned bits of the result. A failed existence test is `Some(0)`.
    /// `None` marks a site that must be unreachable for verification to pass.
    pub value: Option<u64>,
}

/// A decoded record. The access string and type identity borrow local BTF.
struct Record<'a> {
    /// Original section index and byte offset.
    address: Address,

    /// Identity before stripping qualifiers.
    root: Definition<'a>,

    /// Local path, type marker or enumerator index.
    access: &'a str,

    /// Operation requested by the producer.
    kind: CoreKind,
}

pub(super) type Patches = BTreeMap<Address, Patch>;

/// Whether two functions take and return compatible types. Each comes with
/// its type information.
pub(super) fn same_signature(
    (local, a): (&Btf<'_>, u32),
    (target, b): (&Btf<'_>, u32),
) -> Result<bool, Error> {
    let mode = Mode::Compatible;
    let comparison = Comparison {
        local,
        target,
        mode,
    };
    let (a, b) = (local.type_by_id(a)?, target.type_by_id(b)?);
    comparison.matches(a, b, &mut Budget::default())
}

fn records<'a>(
    bytes: &[u8],
    local: &'a Btf<'_>,
    parts: &Parts<'_>,
) -> Result<Vec<Record<'a>>, Error> {
    let width = word(bytes, 0)? as usize;
    if width != 16 {
        return Err(Error::Unsupported(format!("CO-RE record width {width}")));
    }
    let mut rest = &bytes[4..];
    let mut records = Vec::new();
    while !rest.is_empty() {
        let section = identifier(local, word(rest, 0)?)?;
        let count = word(rest, 4)? as usize;
        let &id = parts
            .sections
            .get(section)
            .ok_or(Error::Invalid("CO-RE section"))?;
        if count == 0 || count > 262_144 - records.len() {
            return Err(Error::Limit("CO-RE records"));
        }
        let (group, next) = rest[8..]
            .split_at_checked(count * width)
            .ok_or(Error::Invalid("short CO-RE record group"))?;
        for raw in group.chunks_exact(width) {
            let offset = word(raw, 0)?;
            if offset % 8 != 0 {
                return Err(Error::Invalid("unaligned CO-RE offset"));
            }
            records.push(Record {
                address: (id, offset),
                root: local.definition_by_id(word(raw, 4)?)?,
                access: identifier(local, word(raw, 8)?)?,
                kind: CoreKind::decode(word(raw, 12)?)?,
            });
        }
        rest = next;
    }
    Ok(records)
}

/// Scan the target directory once, retaining only requested names. Narrow
/// candidates across records for each local declaration independently.
pub(super) fn resolve(
    bytes: &[u8],
    local: &Btf<'_>,
    target: &Btf<'_>,
    parts: &Parts<'_>,
) -> Result<Patches, Error> {
    if local.is_little_endian() != target.is_little_endian() {
        return Err(Error::BtfByteOrder);
    }
    let records = records(bytes, local, parts)?;
    if target.base().is_some() && !records.is_empty() {
        let reason = "CO-RE against the types of a module";
        return Err(Error::Unsupported(reason.into()));
    }
    let mut names = BTreeMap::new();
    let mut kinds = Vec::new();
    for record in &records {
        if record.kind != CoreKind::TypeIdLocal {
            if !kinds.contains(&record.root.kind()) {
                kinds.push(record.root.kind());
            }
            let key = local.identifier_at(record.root.name_offset())?;
            names.entry(essential(key)).or_insert_with(Vec::new);
        }
    }
    if !names.is_empty() {
        // Most kernel definitions are functions, prototypes or unnamed
        // types. Skip unrelated kinds before scanning any name or suffix.
        for d in target
            .definitions()
            .filter(|d| d.name_offset() != 0 && kinds.contains(&d.kind()))
        {
            let key = name(target, d.name_offset())?;
            if let Some(ids) = names.get_mut(essential(key)) {
                ids.push(d.id());
            }
        }
    }
    let mut budget = Budget::default();
    let mut candidates = BTreeMap::new();
    let mut patches = Patches::new();
    for rec in records {
        let query = Query::parse(local, &rec, &mut budget)?;
        let value = if rec.kind == CoreKind::TypeIdLocal {
            Some(query.original)
        } else {
            let key = essential(local.identifier_at(rec.root.name_offset())?);
            let ids = match candidates.entry(rec.root.id()) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let mut compatible = Vec::new();
                    for &id in &names[key] {
                        budget.step()?;
                        if target.definition_by_id(id)?.kind() == rec.root.kind() {
                            compatible.push(id);
                        }
                    }
                    entry.insert(compatible)
                }
            };
            // Compact matches in place. No match leaves the candidate set
            // intact for the next, potentially independent existence query.
            let mut matched = 0;
            let mut result = None;
            for i in 0..ids.len() {
                let id = ids[i];
                budget.step()?;
                let Some(next) = query.evaluate(local, target, id, &mut budget)? else {
                    continue;
                };
                if result.replace(next).is_some_and(|earlier| earlier != next) {
                    return Err(Error::Ambiguous(String::from_utf8_lossy(key).into_owned()));
                }
                ids[matched] = id;
                matched += 1;
            }
            if matched != 0 {
                ids.truncate(matched);
            }
            result.or_else(|| rec.kind.absent_is_zero().then_some(Fact::constant(0)))
        };
        let patch = Patch::new(&rec, query.original, value);
        if patches.insert(rec.address, patch).is_some() {
            return Err(Error::Invalid("duplicate CO-RE relocation"));
        }
    }
    Ok(patches)
}

/// Result and the additional constraints for a memory instruction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Fact {
    /// Exact 64-bit operand before fitting it to the instruction.
    value: u64,

    /// Compare candidate positions even when the query is existence or size.
    position: Option<u64>,

    /// Leaf width and permitted conversions for a load or store.
    memory: Option<(u32, Width)>,

    /// Some producer bitfield encodings and type IDs can be renumbered.
    validate: bool,
}

impl Fact {
    fn constant(value: u64) -> Self {
        Self {
            value,
            position: None,
            memory: None,
            validate: true,
        }
    }
}

/// Whether a change of memory access width preserves the representation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Width {
    /// Zero-extension of an ordinary unsigned integer.
    Unsigned,

    /// Pointers may shrink for a 32-bit kernel.
    Pointer,

    /// No automatic change of width.
    Fixed,
}
