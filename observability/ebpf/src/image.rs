//! Inspect relocatable BPF ELF objects offline, then bind a loader to the
//! checked bytes. Only request the full inventory when needed.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::collections::btree_map;
use std::ffi::CString;
use std::num::NonZeroU32;
#[cfg(feature = "loader")]
use std::path::PathBuf;
use std::sync::Arc;

mod declarations;
mod kernel;
mod link;
mod metadata;
#[cfg(feature = "loader")]
pub(crate) use metadata::REGISTERS;
mod objects;
mod relocate;
mod section;
mod structure;
#[cfg(any(feature = "loader", test))]
mod value;

pub use link::{JumpTable, Program};
#[cfg(feature = "loader")]
pub(crate) use link::{set_src, src};
use object::read::elf::ElfFile64 as Elf;
pub use relocate::{CoreKind, CoreRelocation};
pub use section::{Entry, Place, ProgramSection};
pub use structure::{Structure, Value as MemberValue};
#[cfg(any(feature = "loader", test))]
pub(crate) use value::{fields_of, follows_addresses};

use object::{Architecture, Object, ObjectKind, ObjectSection, ObjectSymbol, SymbolKind};

use crate::fields::Fields;
use crate::globals::{Globals, Value};
#[cfg(feature = "loader")]
use crate::loader::{Signature, Token};
use crate::maps::Layout;
use crate::producer::kernel::question;
use crate::uapi::MapType;
use kernel::{Kernel, Lacking, Question};
use link::Externals;

/// Bound both the parser and the build helper's file read.
pub(crate) const MAX_OBJECT_BYTES: usize = 32 << 20;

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

    /// Section and symbol index borrowed from the same input.
    elf: Elf<'data>,

    /// Patch eligibility for each ELF symbol name.
    symbols: BTreeMap<&'data str, Symbol<'data>>,

    /// Whether the object uses the host byte order.
    native: bool,
}

/// Contract or ELF decoding failure. No diagnostics contain patched values.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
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

    /// The program uses a function, variable or type of the kernel, and no
    /// target was given.
    #[error("{0} belongs to the kernel, so binding needs the target's BTF")]
    Target(String),

    /// The target lacks something that the program uses without a check.
    #[error("the target kernel has no {0}, and the program does not check for it")]
    Absent(String),

    /// The program reads a field of the kernel with another size.
    #[error("{field} has {kernel} bytes in the target kernel, but the program reads {program}")]
    FieldWidth {
        /// Path of the field.
        field: String,

        /// Size in the target kernel.
        kernel: u32,

        /// Size of the Rust type.
        program: u32,
    },

    /// An inconsistent object or unsupported declaration.
    #[error("invalid eBPF object: {0}")]
    Invalid(&'static str),

    /// The input exceeds a documented bound.
    #[error("eBPF object exceeds limit on {0}")]
    Limit(&'static str),

    /// A declaration, feature or relocation outside this loader's scope.
    #[error("unsupported eBPF feature: {0}")]
    Unsupported(String),

    /// The object has no such program.
    #[error("no program named {0}")]
    Program(String),

    /// A map cannot be exclusive, or a program cannot have a signature.
    #[error("{name} {reason}")]
    Unfit {
        /// Map or program.
        name: String,

        /// What is in the way.
        reason: &'static str,
    },

    /// An override refers to an absent or internal data map.
    #[error("no configurable map named {0}")]
    Map(String),

    /// Object layout metadata could not be decoded.
    #[error("reading .BTF layouts")]
    Btf(#[from] crate::btf::Error),

    /// More than one section claims to be the object's type metadata.
    #[error("duplicate .BTF section")]
    DuplicateBtf,

    /// The ELF and the embedded types describe incompatible byte orders.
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
        if bytes.len() > MAX_OBJECT_BYTES {
            return Err(Error::Limit("object bytes"));
        }
        if !bytes.starts_with(b"\x7fELF\x02") {
            return Err(Error::Format);
        }
        let elf = Elf::parse(bytes)?;
        if elf.architecture() != Architecture::Bpf || elf.kind() != ObjectKind::Relocatable {
            return Err(Error::Format);
        }
        declarations::limits(&elf)?;
        let mut symbols = BTreeMap::new();
        for symbol in elf.symbols() {
            let name = symbol.name()?;
            if name.is_empty() {
                continue;
            }
            let entry = match symbols.entry(name) {
                btree_map::Entry::Occupied(mut entry) => {
                    entry.insert(Symbol::Ambiguous);
                    continue;
                }
                btree_map::Entry::Vacant(entry) => entry,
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
            elf,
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
    pub fn btf(&self) -> Result<Option<crate::btf::Btf<'data>>, Error> {
        use crate::btf::{Btf, PointerSize};

        let elf = &self.elf;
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

    /// Decode maps and named entry points in either byte order.
    ///
    /// # Errors
    ///
    /// Rejects unsupported sections, malformed declarations or duplicate names.
    pub fn inventory(&self) -> Result<Inventory, Error> {
        Ok(declarations::read(&self.elf, self.btf()?.as_ref())?.inventory)
    }

    /// The producer's own value of a global with four or eight bytes.
    #[cfg(feature = "bindings")]
    pub(crate) fn initial(&self, global: Global<'_>) -> Result<u64, Error> {
        let invalid = || Error::Invalid("global location");
        let data = self
            .elf
            .section_by_name(global.section)
            .ok_or_else(invalid)?
            .data()?;
        let bytes = usize::try_from(global.offset)
            .ok()
            .and_then(|start| data.get(start..))
            .ok_or_else(invalid)?;
        let little = self.elf.is_little_endian();
        if global.size == 4 {
            let word = *bytes.first_chunk().ok_or_else(invalid)?;
            let read = if little {
                u32::from_le_bytes
            } else {
                u32::from_be_bytes
            };
            Ok(read(word).into())
        } else {
            let word = *bytes.first_chunk().ok_or_else(invalid)?;
            let read = if little {
                u64::from_le_bytes
            } else {
                u64::from_be_bytes
            };
            Ok(read(word))
        }
    }

    /// Targets named in the sections of entry points, by entry point.
    #[cfg(feature = "bindings")]
    pub(crate) fn targets(&self) -> Result<BTreeMap<&'data str, &'data str>, Error> {
        let mut targets = BTreeMap::new();
        for symbol in self.elf.symbols() {
            let Some(index) = symbol
                .section_index()
                .filter(|_| symbol.kind() == SymbolKind::Text && symbol.is_global())
            else {
                continue;
            };
            let section = self.elf.section_by_index(index)?.name()?;
            if let Some(target) = declarations::target(section) {
                targets.insert(symbol.name()?, target);
            }
        }
        Ok(targets)
    }

    /// Apply overrides to private data images and link each entry with its
    /// reachable subprograms. This operation does no I/O.
    ///
    /// ```no_run
    /// use rsl_ebpf::{globals::Globals, image::Image};
    /// # fn inspect(bytes: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut globals = Globals::default();
    /// globals.set("SAMPLE_EVERY", 10u32)?;
    /// let plan = Image::parse(bytes)?.bind(&globals)?;
    /// for (name, program) in plan.programs() {
    ///     println!("{name} has {} instructions", program.instructions().len() / 8);
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects invalid bindings, incompatible objects, unresolved references
    /// and anything that depends on a kernel: CO-RE records, its functions,
    /// variables and types. Use [`Self::bind_for`] with target BTF for those.
    pub fn bind(&self, bindings: &Globals<'_>) -> Result<Prepared<'data>, Error> {
        self.prepare(bindings, None, &[])
    }

    /// Bind globals and CO-RE records against an explicit target. No kernel
    /// access is needed. The linked plan owns its patches and can outlive
    /// the target BTF. Supply the target pointer size for pointer accesses.
    ///
    /// ```
    /// use rsl_ebpf::{btf::{Btf, PointerSize}, globals::Globals, image::Image};
    /// fn inspect(object: &[u8], kernel: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    ///     let target = Btf::parse(kernel)?.with_pointer_size(PointerSize::Bits64);
    ///     let plan = Image::parse(object)?.bind_for(&Globals::default(), &target)?;
    ///     for (_, program) in plan.programs() {
    ///         for patch in program.core_relocations() {
    ///             println!("{:?} at {} = {:?}", patch.kind, patch.instruction, patch.value);
    ///         }
    ///     }
    ///     Ok(())
    /// }
    /// ```
    ///
    /// A missing field or enum value can be guarded by an existence check.
    /// Instructions that depend on an unavailable value become invalid
    /// helper calls. The verifier must prove they are unreachable. Look for
    /// [`CoreRelocation::value`] equal to `None` to reject these offline.
    ///
    /// # Errors
    ///
    /// Includes the object and binding errors of [`Self::bind`], malformed
    /// access paths, conflicting candidates, incompatible byte orders,
    /// invalid instruction sites and relocation work limits. A module's
    /// types cannot be the target of CO-RE records.
    pub fn bind_for(
        &self,
        bindings: &Globals<'_>,
        target: &btf::Btf<'_>,
    ) -> Result<Prepared<'data>, Error> {
        self.bind_with(bindings, target, &[])
    }

    /// Bind for a kernel and for modules whose functions, variables or types
    /// the programs use. The kernel is searched first.
    ///
    /// ```no_run
    /// # #[cfg(feature = "loader")]
    /// # fn plan(image: &rsl_ebpf::image::Image<'_>) -> Result<(), Box<dyn std::error::Error>> {
    /// use rsl_ebpf::{btf::Btf, globals::Globals, loader::ModuleTypes};
    ///
    /// let kernel = std::fs::read("/sys/kernel/btf/vmlinux")?;
    /// let kernel = Btf::parse(&kernel)?;
    /// let tracking = ModuleTypes::open("nf_conntrack")?;
    /// let modules = [tracking.parse(&kernel)?];
    /// let plan = image.bind_with(&Globals::default(), &kernel, &modules)?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::bind_for`], and
    /// [`Error::Absent`] for something that neither the kernel nor a
    /// module has.
    pub fn bind_with(
        &self,
        bindings: &Globals<'_>,
        kernel: &btf::Btf<'_>,
        modules: &[btf::Btf<'_>],
    ) -> Result<Prepared<'data>, Error> {
        self.prepare(bindings, Some(kernel), modules)
    }

    fn prepare(
        &self,
        bindings: &Globals<'_>,
        target: Option<&btf::Btf<'_>>,
        modules: &[btf::Btf<'_>],
    ) -> Result<Prepared<'data>, Error> {
        self.validate(bindings)?;
        let types = self.btf()?;
        let mut parts = declarations::read(&self.elf, types.as_ref())?;
        for (name, value) in bindings.iter() {
            let Some(Symbol::ReadOnly(global)) = self.symbols.get(name) else {
                return Err(Error::NotReadOnly(name.into()));
            };
            let dest = parts
                .initial
                .get_mut(global.section)
                .and_then(|data| {
                    data.to_mut().get_mut(
                        usize::try_from(global.offset).ok()?
                            ..usize::try_from(global.offset + global.size).ok()?,
                    )
                })
                .ok_or_else(|| Error::Bounds(name.into()))?;
            match value {
                Value::U32(v) => dest.copy_from_slice(&v.to_ne_bytes()),
                Value::U64(v) => dest.copy_from_slice(&v.to_ne_bytes()),
            }
        }
        let asked = parts
            .initial
            .get(question::SECTION)
            .map_or_else(Vec::new, |section| section.to_vec());
        let externals = if target.is_none() && modules.is_empty() && asked.is_empty() {
            Externals::new(Kernel::default(), Lacking::default(), &[], types.as_ref())?
        } else {
            let questions = kernel::questions(&asked)?;
            let undefined = link::undefined(&self.elf)?;
            let names = undefined.iter().copied();
            let names = names.chain(questions.iter().map(Question::name));
            let kernel = Kernel::new(target, modules, names)?;
            let lacking = match parts.initial.get_mut(question::SECTION) {
                Some(section) => kernel.answer(&questions, section.to_mut())?,
                None => Lacking::default(),
            };
            Externals::new(kernel, lacking, &undefined, types.as_ref())?
        };
        let mut metadata = metadata::prepare(&self.elf, types.as_ref(), &parts, target)?;
        metadata.describe(&mut parts)?;
        let programs = link::link(
            &self.elf,
            &parts,
            &metadata.functions,
            &metadata.lines,
            metadata.core,
            externals,
        )?;
        Ok(Prepared {
            bytes: self.bytes,
            inventory: parts.inventory,
            initial: parts.initial,
            programs,
            btf: metadata.bytes,
            license: parts.license,
            #[cfg(feature = "loader")]
            pins: BTreeMap::new(),
            #[cfg(feature = "loader")]
            token: None,
            #[cfg(feature = "loader")]
            exclusive: BTreeMap::new(),
            #[cfg(feature = "loader")]
            signatures: BTreeMap::new(),
        })
    }
}

/// Native object with globals bound and calls resolved. Map references
/// remain symbolic until each load. A plan can be used more than once.
#[must_use]
pub struct Prepared<'data> {
    /// Exact checked bytes.
    bytes: &'data [u8],

    /// Declarations with any configured capacity changes.
    inventory: Inventory,

    /// Borrow data from the ELF until an override requires a private copy.
    initial: BTreeMap<String, Cow<'data, [u8]>>,

    /// Share linked code across independent loads of this plan.
    pub(crate) programs: BTreeMap<String, Arc<Program>>,

    /// Normalized kernel-facing BTF, when present.
    btf: Option<Vec<u8>>,

    /// Object license passed verbatim to the verifier.
    license: Option<CString>,

    /// Explicit paths for persistent maps.
    #[cfg(feature = "loader")]
    pub(crate) pins: BTreeMap<String, PathBuf>,

    /// Permission to load in a user namespace.
    #[cfg(feature = "loader")]
    pub(crate) token: Option<Token>,

    /// Maps and the only program that may use each.
    #[cfg(feature = "loader")]
    pub(crate) exclusive: BTreeMap<String, String>,

    /// Signatures of programs.
    #[cfg(feature = "loader")]
    pub(crate) signatures: BTreeMap<String, Signature>,
}

impl<'data> Prepared<'data> {
    /// Unmodified bytes, useful for application-level identity checks.
    #[must_use]
    pub fn source(&self) -> &'data [u8] {
        self.bytes
    }

    /// Declarations, including any capacity overrides.
    #[must_use]
    pub fn inventory(&self) -> &Inventory {
        &self.inventory
    }

    /// Entry points in name order.
    pub fn programs(&self) -> impl ExactSizeIterator<Item = (&str, &Program)> {
        self.programs
            .iter()
            .map(|(name, p)| (name.as_str(), p.as_ref()))
    }

    /// Type data with DATASEC sizes and locations resolved.
    #[must_use]
    pub fn btf_bytes(&self) -> Option<&[u8]> {
        self.btf.as_deref()
    }

    /// Explicit license, absent for data-only objects.
    #[must_use]
    pub fn license(&self) -> Option<&std::ffi::CStr> {
        self.license.as_deref()
    }

    /// Initial value of a global data map, including scalar overrides, or
    /// what a C object places at the start of its arena.
    /// Zero-filled BSS uses the kernel's default and returns `None`.
    #[must_use]
    pub fn initial_value(&self, section: &str) -> Option<&[u8]> {
        self.initial.get(section).map(AsRef::as_ref)
    }

    fn configurable(&mut self, name: &str) -> Result<&mut Map, Error> {
        self.inventory
            .maps
            .get_mut(name)
            .filter(|m| matches!(m.section, MapSection::Maps | MapSection::BtfMaps))
            .ok_or_else(|| Error::Map(name.into()))
    }

    /// Set the capacity on subsequent loads.
    ///
    /// # Errors
    ///
    /// Rejects absent and internal maps. The kernel checks type-specific limits.
    pub fn map_max_entries(&mut self, name: &str, entries: u32) -> Result<&mut Self, Error> {
        self.configurable(name)?.layout.max_entries = entries;
        Ok(self)
    }

    /// Take the memory of a map from this NUMA node on subsequent loads.
    /// Linux refuses that for some kinds, among them hash maps and arrays
    /// with a value for each CPU, arenas, and storage on sockets, threads,
    /// inodes and cgroups. An existing pin is opened wherever it is.
    ///
    /// # Errors
    ///
    /// Rejects absent and internal maps, and `u32::MAX`, which means no node
    /// to Linux. The kernel checks every other node.
    pub fn map_numa_node(&mut self, name: &str, node: u32) -> Result<&mut Self, Error> {
        if node == u32::MAX {
            return Err(Error::Invalid("NUMA node"));
        }
        let map = self.configurable(name)?;
        map.layout.flags |= NUMA_NODE;
        map.numa_node = node;
        Ok(self)
    }

    /// Keep a map in the hardware of a network interface on subsequent loads,
    /// for programs that run [there](crate::program::XdpMode::Hardware). They
    /// can use only maps of the same device.
    ///
    /// The host reads and changes such a map one entry at a time. Methods for
    /// many entries and [`HashMap::take`](crate::loader::HashMap::take) are
    /// `Unsupported`. The map has no type information. Creating it needs
    /// `CAP_SYS_ADMIN` and an interface in the current network namespace.
    ///
    /// The contents are lost when the interface goes away. Every use of the
    /// map then fails with `ENODEV`, and so does a load that finds its pin.
    ///
    /// # Errors
    ///
    /// Rejects absent and internal maps, and every kind but hash maps and
    /// arrays. The driver checks the size and the flags when it makes the map.
    pub fn map_hardware(&mut self, name: &str, interface: NonZeroU32) -> Result<&mut Self, Error> {
        const HASH: u32 = MapType::Hash.number();
        const ARRAY: u32 = MapType::Array.number();
        let map = self.configurable(name)?;
        if !matches!(map.layout.kind, HASH | ARRAY) {
            return Err(Error::Invalid("kind of map for hardware"));
        }
        map.interface = Some(interface);
        Ok(self)
    }

    /// Require a compatible pin or create a new pin at this path.
    ///
    /// Reusing a map with timers, locks or work needs `CAP_SYS_ADMIN`, because
    /// the loader compares their places. In a user namespace, that takes a
    /// [token](Self::token) as well. Without the capability, a pinned map that
    /// has some passes for one without.
    ///
    /// # Errors
    ///
    /// Rejects absent and internal maps.
    #[cfg(feature = "loader")]
    pub fn map_pin_path(
        &mut self,
        name: &str,
        path: impl Into<PathBuf>,
    ) -> Result<&mut Self, Error> {
        self.configurable(name)?;
        self.pins.insert(name.into(), path.into());
        Ok(self)
    }

    /// Load with the permissions of this token, in a container for example.
    /// The maps and programs of the object use it, also those that are
    /// created or verified later.
    #[cfg(feature = "loader")]
    pub fn token(&mut self, token: Token) -> &mut Self {
        self.token = Some(token);
        self
    }
}

/// The creation parameters name a NUMA node (`BPF_F_NUMA_NODE`).
pub(crate) const NUMA_NODE: u32 = 1 << 2;

/// Where a map was declared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapSection {
    /// A C-compatible `maps` record.
    Maps,

    /// BTF-described `.maps` entry.
    BtfMaps,

    /// Read-only globals, frozen after initialization.
    Rodata,

    /// Initialized writable globals.
    Data,

    /// Zero-filled writable globals.
    Bss,
}

/// Map metadata retained after the ELF is released.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Map {
    /// Creation parameters.
    pub layout: Layout,

    /// Origin in the ELF.
    pub section: MapSection,

    /// Key and value type IDs in this object's BTF. Zero denotes no type.
    pub types: [u32; 2],

    /// The declaration requests persistent storage. Supply an explicit path.
    pub pin_by_name: bool,

    /// Parameter of the kind, such as the number of hash functions of a
    /// Bloom filter. Zero for most kinds.
    pub extra: u64,

    /// NUMA node for the memory of the map. Linux looks at it only with
    /// `BPF_F_NUMA_NODE` in the flags of the layout.
    pub numa_node: u32,

    /// The interface whose hardware holds the map, chosen with
    /// [`Prepared::map_hardware`].
    pub interface: Option<NonZeroU32>,

    /// Timers, locks and work in each value, which the loader describes to
    /// Linux. A C declaration has them in its value type instead.
    pub fields: Fields,

    /// What each value of a map of maps looks like.
    pub inner: Option<Inner>,
}

impl Map {
    /// Declare a map with a layout alone.
    pub(crate) const fn new(layout: Layout, section: MapSection) -> Self {
        Self {
            layout,
            section,
            types: [0; 2],
            pin_by_name: false,
            extra: 0,
            numa_node: 0,
            interface: None,
            fields: Fields::NONE,
            inner: None,
        }
    }
}

/// The maps that a map of maps can hold. Linux requires each of them to
/// have the same creation parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inner {
    /// Creation parameters.
    pub layout: Layout,

    /// Key and value type IDs, as for [`Map::types`].
    pub types: [u32; 2],

    /// Parameter of the kind, as for [`Map::extra`].
    pub extra: u64,

    /// NUMA node, as for [`Map::numa_node`].
    pub numa_node: u32,

    /// Timers, locks and work in each value, as for [`Map::fields`].
    pub fields: Fields,
}

/// Ordered declarations. Remove each expected entry when auditing a
/// closed contract so unfamiliar programs and maps remain visible.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inventory {
    /// Entry symbol names and what their sections declare.
    pub programs: BTreeMap<String, Entry>,

    /// Explicit maps and internal data maps.
    pub maps: BTreeMap<String, Map>,

    /// Structures of kernel callbacks by symbol name.
    pub structures: BTreeMap<String, Structure>,
}

#[cfg(test)]
mod tests;
