//! Inspect relocatable BPF ELF objects offline, then bind a loader to the
//! checked bytes. Only request the full inventory when needed.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::path::Path;

use aya_obj::{EbpfSectionKind, ProgramSection};
use object::{
    Architecture, BinaryFormat, Object, ObjectKind, ObjectSection, ObjectSymbol, SymbolKind,
};

use crate::globals::{Globals, Value};
use crate::maps::Layout;

/// The metadata needed to validate an override. No global values are read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Global<'data> {
    /// Name of the read-only section.
    pub section: &'data str,

    /// Offset in this section.
    pub offset: u64,

    /// Size in bytes, before any overrides.
    pub size: u64,
}

/// A name’s eligibility for a single read-only override.
#[derive(Clone, Copy)]
enum Symbol<'data> {
    /// One addressable read-only data symbol.
    ReadOnly(Global<'data>),

    /// A symbol that cannot be patched as read-only data.
    Other,

    /// Several definitions share this name.
    Ambiguous,
}

/// A symbol index borrowing its names from a BPF ELF. No kernel access.
pub struct Image<'data> {
    /// Original object used for both validation and loading.
    bytes: &'data [u8],

    /// Patch eligibility for each ELF symbol name.
    symbols: BTreeMap<&'data str, Symbol<'data>>,

    /// Whether the object uses the host byte order.
    native: bool,
}

/// Contract or ELF decoding failure. No diagnostics contain patched values.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An ill-formed ELF header, section or symbol table.
    #[error("reading ELF metadata")]
    Elf(#[from] object::Error),

    /// A different file format or architecture.
    #[error("expected a relocatable 64-bit BPF ELF")]
    Format,

    /// Native scalar bindings cannot be applied to the other byte order.
    #[error("BPF object and host use different byte orders")]
    ByteOrder,

    /// No definition for a required binding.
    #[error("required global {0} is missing")]
    Missing(String),

    /// The name does not identify one symbol unambiguously.
    #[error("several symbols named {0}")]
    Ambiguous(String),

    /// The symbol cannot be safely patched as read-only data.
    #[error("{0} is not a defined read-only data symbol")]
    NotReadOnly(String),

    /// The symbol's extent falls outside of its containing section.
    #[error("global {0} extends outside its section")]
    Bounds(String),

    /// The override has a different size from the definition.
    #[error("global {name} requires {declared} bytes, binding has {supplied}")]
    Width {
        /// ELF symbol name.
        name: String,

        /// Symbol size.
        declared: u64,

        /// Binding width.
        supplied: u64,
    },

    /// An override would also change another exported symbol.
    #[error("overlapping globals {0} and {1}")]
    Overlap(String, String),

    /// A malformed program, map, relocation, or BTF section.
    #[error("reading eBPF object declarations")]
    Object(#[from] aya_obj::ParseError),

    /// Object layout metadata could not be decoded.
    #[cfg(feature = "btf")]
    #[error("reading .BTF layouts")]
    Btf(#[from] crate::btf::Error),

    /// More than one section claims to be the object's type metadata.
    #[cfg(feature = "btf")]
    #[error("duplicate .BTF section")]
    DuplicateBtf,

    /// The ELF and the embedded types describe incompatible byte orders.
    #[cfg(feature = "btf")]
    #[error(".BTF byte order disagrees with ELF")]
    BtfByteOrder,
}

impl<'data> Image<'data> {
    /// Index the symbols. Both little- and big-endian objects can be inspected.
    ///
    /// # Errors
    ///
    /// Rejects malformed objects, unsupported ELF formats and invalid symbol data.
    /// Requires a relocatable 64-bit BPF object.
    pub fn parse(bytes: &'data [u8]) -> Result<Self, Error> {
        let elf = object::File::parse(bytes)?;
        if elf.format() != BinaryFormat::Elf
            || elf.architecture() != Architecture::Bpf
            || elf.kind() != ObjectKind::Relocatable
            || !elf.is_64()
        {
            return Err(Error::Format);
        }
        let mut symbols = BTreeMap::new();
        for symbol in elf.symbols() {
            let name = symbol.name()?;
            if name.is_empty() {
                continue;
            }
            let entry = match symbols.entry(name) {
                Entry::Occupied(mut entry) => {
                    entry.insert(Symbol::Ambiguous);
                    continue;
                }
                Entry::Vacant(entry) => entry,
            };
            let Some(index) = symbol.section_index().filter(|_| {
                symbol.kind() == SymbolKind::Data && symbol.is_global() && symbol.is_definition()
            }) else {
                entry.insert(Symbol::Other);
                continue;
            };
            let section = elf.section_by_index(index)?;
            let section_name = section.name()?;
            if !(section_name == ".rodata" || section_name.starts_with(".rodata."))
                || section.kind() != object::SectionKind::ReadOnlyData
            {
                entry.insert(Symbol::Other);
                continue;
            }
            let global = Global {
                section: section_name,
                offset: symbol.address(),
                size: symbol.size(),
            };
            let size = section.data()?.len() as u64;
            if section.address() != 0
                || global
                    .offset
                    .checked_add(global.size)
                    .is_none_or(|end| end > size)
            {
                return Err(Error::Bounds(name.into()));
            }
            entry.insert(Symbol::ReadOnly(global));
        }
        Ok(Self {
            bytes,
            symbols,
            native: elf.is_little_endian() == cfg!(target_endian = "little"),
        })
    }

    /// Read the object's own type layouts, borrowing its unrelocated
    /// `.BTF` section. An object without BTF returns `None`. BPF pointers
    /// are eight bytes. Use the target kernel's BTF for kernel layouts.
    ///
    /// Struct fields are usable before relocation. This does not apply
    /// DATASEC or CO-RE relocations or read line information.
    ///
    /// # Errors
    ///
    /// Rejects duplicate or malformed BTF sections and byte order inconsistent with the
    /// ELF header. An absent section returns `Ok(None)`.
    #[cfg(feature = "btf")]
    pub fn btf(&self) -> Result<Option<crate::btf::Btf<'data>>, Error> {
        use crate::btf::{Btf, PointerSize};

        let elf = object::File::parse(self.bytes)?;
        let mut found = None;
        for section in elf.sections() {
            if section.name_bytes()? != b".BTF" {
                continue;
            }
            if found.is_some() {
                return Err(Error::DuplicateBtf);
            }
            found = Some(section);
        }
        let Some(section) = found else {
            return Ok(None);
        };
        let raw = section.data()?;
        let btf = Btf::parse(raw)?;
        if elf.is_little_endian() != raw.starts_with(&0xeb9fu16.to_le_bytes()) {
            return Err(Error::BtfByteOrder);
        }
        Ok(Some(btf.with_pointer_size(PointerSize::Bits64)))
    }

    /// Exported, unambiguous read-only data symbols in name order.
    pub fn globals(&self) -> impl Iterator<Item = (&'data str, Global<'data>)> + '_ {
        self.symbols
            .iter()
            .filter_map(|(&name, symbol)| match symbol {
                Symbol::ReadOnly(global) => Some((name, *global)),
                _ => None,
            })
    }

    /// Require every supplied name to be a unique, in-bounds, read-only
    /// scalar of the declared width. A binding cannot overlap another
    /// export returned by [`Self::globals`], even one that keeps its default.
    ///
    /// # Errors
    ///
    /// Rejects byte-order mismatches, missing or ambiguous symbols, incompatible sizes,
    /// non-read-only data and overlapping exports.
    pub fn validate(&self, bindings: &Globals<'_>) -> Result<(), Error> {
        if !self.native {
            return Err(Error::ByteOrder);
        }
        let mut spans = Vec::with_capacity(bindings.iter().len());
        for (name, value) in bindings.iter() {
            let global = match self.symbols.get(name) {
                None => return Err(Error::Missing(name.into())),
                Some(Symbol::Other) => return Err(Error::NotReadOnly(name.into())),
                Some(Symbol::Ambiguous) => return Err(Error::Ambiguous(name.into())),
                Some(Symbol::ReadOnly(global)) => *global,
            };
            let supplied = match value {
                Value::U32(_) => 4,
                Value::U64(_) => 8,
            };
            if supplied != global.size {
                return Err(Error::Width {
                    name: name.into(),
                    declared: global.size,
                    supplied,
                });
            }
            spans.push((global.section, global.offset, global.size, name));
        }
        spans.sort_unstable();
        for pair in spans.windows(2) {
            let (section, offset, size, name) = pair[0];
            let (other_section, other_offset, _, other) = pair[1];
            if section == other_section && offset + size > other_offset {
                return Err(Error::Overlap(name.into(), other.into()));
            }
        }

        // The disjoint overrides are now sorted by end as well as start.
        // Check each nonempty export against the first possible overlap.
        for (name, global) in self.globals().filter(|(_, g)| g.size != 0) {
            let first = spans.partition_point(|&(section, offset, size, _)| {
                (section, offset + size) <= (global.section, global.offset)
            });
            let Some(&(section, offset, _, other)) = spans.get(first) else {
                continue;
            };
            if section == global.section && offset < global.offset + global.size && name != other {
                return Err(Error::Overlap(other.into(), name.into()));
            }
        }
        Ok(())
    }

    /// Validate the overrides before constructing Aya's loader, which
    /// reads kernel BTF by default. The symbol index can then be dropped.
    /// Use [`Self::validate`] alone for offline checks.
    ///
    /// ```no_run
    /// use rsl_ebpf::{globals::Globals, image::Image};
    /// # fn open(bytes: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut globals = Globals::default();
    /// globals.set("SAMPLE_EVERY", 10u32)?;
    /// let object = Image::parse(bytes)?.bind(&globals)?.load()?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the binding error from [`Self::validate`] before constructing the loader.
    pub fn bind<'config>(
        &self,
        bindings: &'config Globals<'_>,
    ) -> Result<Prepared<'data, 'config>, Error> {
        self.validate(bindings)?;
        Ok(Prepared {
            bytes: self.bytes,
            loader: bindings.loader(),
        })
    }

    /// Decode BTF-defined and legacy maps and program section kinds, with
    /// no attempt to create maps, check privileges, attach or pin.
    ///
    /// # Errors
    ///
    /// Returns a parse error if Aya cannot decode the object and its declarations.
    pub fn inventory(&self) -> Result<Inventory, Error> {
        let object = aya_obj::Object::parse(self.bytes)?;
        Ok(Inventory {
            programs: object
                .programs
                .into_iter()
                .map(|(name, program)| (name, program.section))
                .collect(),
            maps: object
                .maps
                .into_iter()
                .map(|(name, map)| {
                    (
                        name,
                        Map {
                            layout: (&map).into(),
                            section: map.section_kind(),
                        },
                    )
                })
                .collect(),
        })
    }
}

/// A loader tied to the checked ELF and its required overrides. Reuse it
/// with different pin paths to load several instances of the same program.
///
/// ```compile_fail,E0061
/// use rsl_ebpf::image::Prepared;
/// fn substitute(mut checked: Prepared<'_, '_>, other: &[u8]) {
///     let _ = checked.load(other);
/// }
/// ```
#[must_use]
pub struct Prepared<'data, 'config> {
    /// The exact object validated against the bindings.
    bytes: &'data [u8],

    /// Loader borrowing the bindings and optional target BTF.
    loader: aya::EbpfLoader<'config>,
}

impl<'config> Prepared<'_, 'config> {
    /// Select the target kernel BTF for relocations, or disable them with `None`.
    pub fn btf(&mut self, btf: Option<&'config aya::Btf>) -> &mut Self {
        self.loader.btf(btf);
        self
    }

    /// Permit kernel-only maps that Aya cannot expose as typed maps.
    pub fn allow_unsupported_maps(&mut self) -> &mut Self {
        self.loader.allow_unsupported_maps();
        self
    }

    /// Override the capacity when creating the specified map.
    pub fn map_max_entries(&mut self, name: &'config str, entries: u32) -> &mut Self {
        self.loader.map_max_entries(name, entries);
        self
    }

    /// Set the path to create or reuse a pinned map on subsequent loads.
    pub fn map_pin_path(
        &mut self,
        name: &'config str,
        path: impl Into<Cow<'config, Path>>,
    ) -> &mut Self {
        self.loader.map_pin_path(name, path);
        self
    }

    /// Load the checked bytes with all bound overrides required. Programs
    /// remain unattached until the caller installs their hooks.
    ///
    /// # Errors
    ///
    /// Returns the loader error if Aya cannot load the object, apply relocations or
    /// create or reuse the required maps.
    pub fn load(&mut self) -> Result<aya::Ebpf, aya::EbpfError> {
        self.loader.load(self.bytes)
    }
}

/// Map metadata retained after the ELF is released.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Map {
    /// Creation parameters.
    pub layout: Layout,

    /// Identifies explicit map declarations and internal data maps.
    pub section: EbpfSectionKind,
}

/// Ordered declarations. Remove each expected entry when auditing a
/// closed contract so any unrecognized program or mutable map remains visible.
#[derive(Debug)]
pub struct Inventory {
    /// Program names and precise section kinds, including sleepability.
    pub programs: BTreeMap<String, ProgramSection>,

    /// Explicit maps and internal data maps.
    pub maps: BTreeMap<String, Map>,
}

#[cfg(test)]
mod tests;
