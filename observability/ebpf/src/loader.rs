//! Create Linux maps and stage programs for verification. See
//! [`crate::image::Image`] for the offline half of the loader.
//!
//! The ring and attachment can outlive the original object. This fragment
//! attaches just the entry half of the example to inspect individual events.
//!
//! ```no_run
//! use rsl_ebpf::{globals::Globals, image::Image, loader::{RingMap, take}, program::{Hook, Link}};
//!
//! fn start(bytes: &[u8], pid_tgid: u64) -> Result<(RingMap, Link), Box<dyn std::error::Error>> {
//!     let mut bindings = Globals::default();
//!     bindings.set("OWNER", pid_tgid)?;
//!     let mut object = Image::parse(bytes)?.bind(&bindings)?.load()?;
//!     let ring = take::<RingMap>(&mut object, "EVENTS")?;
//!     let link = Hook::TracePoint { category: "syscalls", event: "sys_enter_getpid" }
//!         .install(&mut object, "enter")?;
//!     Ok((ring, link))
//! }
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::io;
use std::num::NonZeroU32;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::sync::Arc;

use crate::btf::Btf;
use crate::fields::{FieldKind, Fields};
use crate::image::{
    self, Inner, Map, MapSection, NUMA_NODE, Prepared, Structure, fields_of, follows_addresses,
};
use crate::inspect::Namespace;
use crate::maps::{Capacity, Layout};
use crate::producer::object;
use crate::program::{Program, Rejection};
use crate::sys;

mod arena;
mod events;
mod maps;
mod modules;
mod perf;
mod recent;
mod sender;
mod signing;
mod stacks;
mod token;
pub use crate::producer::maps::Event;
pub use arena::Arena;
pub use events::{EventError, Events};
pub use maps::{
    Array, BatchError, BloomFilter, CpuMap, Descriptors, DeviceMap, Entries, HashMap, MapData,
    PerCpuArray, PerCpuCounters, PerCpuHashMap, ProgramTable, Queue, RingMap, Storage, Update,
    UserRingMap, check_ring, counter, pinned_map, pinned_map_read_only, pinned_map_write_only,
    typed_pin,
};
pub use modules::ModuleTypes;
pub use perf::{PerfArray, PerfEvents, PerfSample};
pub use recent::Recent;
pub use sender::Sender;
use signing::Rights;
pub(crate) use signing::Sealed;
pub use signing::{Keyring, Signature};
pub use stacks::StackTraces;
pub use token::{Permissions, Token};

use crate::uapi::MapType;

/// `BPF_MAP_TYPE_PERF_EVENT_ARRAY`.
const PERF_EVENT_ARRAY: u32 = MapType::PerfEventArray.number();

/// A failed object instantiation. Verification happens later, per program.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Cannot verify a program without the object's license.
    #[error("missing ELF license")]
    License,

    /// Invalid or missing pin configuration.
    #[error("missing or duplicate pin path for {0}")]
    Pin(String),

    /// The kernel rejected the object type information.
    #[error("loading object BTF: {0}")]
    Btf(#[source] Rejection),

    /// Creation, reuse, initialization or pinning failed. Linux 7.2 and later
    /// can say in the log what is wrong with a new map.
    #[error("opening map {name}: {source}")]
    Map {
        /// Logical map name.
        name: String,

        /// Kernel or layout error.
        source: Rejection,
    },

    /// A map cannot be exclusive, or a program cannot have a signature.
    #[error(transparent)]
    Restriction(#[from] image::Error),

    /// Generated bindings could not take a map from the loaded object.
    #[error(transparent)]
    Take(#[from] TakeError),
}

/// Object resources retained for every deferred verification. Keeping
/// these separate from the public map table prevents descriptor reuse
/// after a caller takes and drops a map.
pub(crate) struct Resources {
    /// All live map descriptors used by instruction relocations.
    pub maps: BTreeMap<String, MapData>,

    /// Local type information, if required.
    pub btf: Option<Arc<OwnedFd>>,

    /// License passed to `BPF_PROG_LOAD`.
    pub license: CString,

    /// Permission to load in a user namespace.
    pub token: Option<Token>,
}

/// Instantiated data maps and independently loadable programs. Links and
/// taken map handles can outlive this object.
pub struct Object {
    /// Handles that have not been taken by the caller.
    maps: BTreeMap<String, MapData>,

    /// Entry point state indexed by the full ELF name.
    programs: BTreeMap<String, Program>,

    /// Maps reachable through a path, so possibly by another process.
    pinned: BTreeSet<String>,

    /// What each map of maps holds.
    inner: BTreeMap<String, Inner>,

    /// Kernel callbacks that can be registered.
    structures: BTreeMap<String, Structure>,

    /// Local type information, if required.
    btf: Option<Arc<OwnedFd>>,

    /// Permission to create maps later on.
    token: Option<Token>,
}

impl Object {
    /// Borrow a map still present in the public table.
    #[must_use]
    pub fn map(&self, name: &str) -> Option<&MapData> {
        self.maps.get(name)
    }

    /// Check the kind, widths and flags of an opened map against an
    /// object declaration before taking it. Capacity and NUMA node can be
    /// overridden by the loader. The handle stays in the object on either
    /// outcome.
    ///
    /// # Errors
    ///
    /// Reports absent maps and the first incompatible property.
    pub fn check_map(&self, name: &str, declaration: Layout) -> Result<(), TakeError> {
        let map = self
            .map(name)
            .ok_or_else(|| TakeError::Missing(name.into()))?;
        let anywhere = |layout: Layout| Layout {
            flags: layout.flags & !NUMA_NODE,
            ..layout
        };
        anywhere(declaration)
            .check(anywhere(map.spec().layout), Capacity::Existing)
            .map_err(|e| {
                TakeError::Invalid(name.into(), io::Error::new(io::ErrorKind::InvalidData, e))
            })
    }

    /// Remove a public map handle. Deferred program verification retains
    /// the original backing map.
    pub fn take_map(&mut self, name: &str) -> Option<MapData> {
        self.maps.remove(name)
    }

    /// Create an empty map which fits into the map of maps with this name.
    /// It lives as long as a handle, a pin or its place in that map.
    ///
    /// # Errors
    ///
    /// Reports a name that does not declare a map of maps, and any error of
    /// the kernel.
    pub fn inner_map(&self, name: &str) -> Result<MapData, TakeError> {
        let inner = self
            .inner
            .get(name)
            .ok_or_else(|| TakeError::Missing(name.into()))?;
        inner_map(inner, self.types(), self.token())
            .map_err(|error| TakeError::Invalid(name.into(), error.into()))
    }

    /// Borrow a program by ELF symbol.
    #[must_use]
    pub fn program(&self, name: &str) -> Option<&Program> {
        self.programs.get(name)
    }

    /// Borrow a program for independent verification or unloading.
    pub fn program_mut(&mut self, name: &str) -> Option<&mut Program> {
        self.programs.get_mut(name)
    }

    /// Declaration of a structure of kernel callbacks, to set what is known
    /// only at run time before [`Self::struct_ops`] or [`Self::register`].
    ///
    /// ```no_run
    /// # use rsl_ebpf::{image::MemberValue, loader::Object};
    /// # fn choose(object: &mut Object, ring: i32) -> Option<()> {
    /// let structure = object.structure_mut("LOOP")?;
    /// let ring = MemberValue::Integer(ring.into());
    /// structure.members.insert("ring_fd".into(), ring);
    /// # Some(())
    /// # }
    /// ```
    pub fn structure_mut(&mut self, name: &str) -> Option<&mut Structure> {
        self.structures.get_mut(name)
    }

    /// Declaration of a structure of kernel callbacks.
    pub(crate) fn structure(&self, name: &str) -> Option<&Structure> {
        self.structures.get(name)
    }

    /// Type information of this object.
    pub(crate) fn types(&self) -> Option<&OwnedFd> {
        self.btf.as_deref()
    }

    /// Permission that this object was loaded with.
    pub(crate) fn token(&self) -> Option<BorrowedFd<'_>> {
        self.token.as_ref().map(AsFd::as_fd)
    }

    /// Release every verification handle. Attached links, pins and sockets
    /// keep their programs running. Any program can then be loaded again.
    pub fn unload(&mut self) {
        for program in self.programs.values_mut() {
            program.release();
        }
    }
}

/// Taking a typed map distinguishes an absent declaration from a bad map.
#[derive(Debug, thiserror::Error)]
pub enum TakeError {
    /// No such map remains in this object.
    #[error("missing eBPF map {0}")]
    Missing(String),

    /// The map could not be converted to the requested type.
    #[error("opening eBPF map {0}: {1}")]
    Invalid(String, #[source] io::Error),
}

/// Take a map once. A failed type conversion leaves the map available.
///
/// # Errors
///
/// Returns the name and reason for a failed lookup or conversion.
pub fn take<M: TryFrom<MapData, Error = io::Error>>(
    object: &mut Object,
    name: &str,
) -> Result<M, TakeError> {
    let map = object
        .map(name)
        .ok_or_else(|| TakeError::Missing(name.into()))?;
    let typed = M::try_from(map.clone()).map_err(|e| TakeError::Invalid(name.into(), e))?;
    object.maps.remove(name);
    Ok(typed)
}

fn map_error(name: &str, source: impl Into<Rejection>) -> Error {
    Error::Map {
        name: name.into(),
        source: source.into(),
    }
}

fn inner_map(
    inner: &Inner,
    btf: Option<&OwnedFd>,
    token: Option<BorrowedFd<'_>>,
) -> Result<MapData, Rejection> {
    let map = Map {
        types: inner.types,
        extra: inner.extra,
        numa_node: inner.numa_node,
        ..Map::new(maps::with_whole_page(inner.layout)?, MapSection::Maps)
    };
    Ok(MapData::from_fd(sys::create(
        "", &map, btf, None, None, token,
    )?)?)
}

/// The timers, locks and other parts of Linux that a map must have. A C object has them
/// in the type of the value.
fn expected_fields(plan: &Prepared<'_>, map: &Map) -> Fields {
    if !map.fields.is_empty() {
        return map.fields;
    }
    plan.btf_bytes()
        .and_then(|bytes| Btf::parse(bytes).ok())
        .and_then(|types| fields_of(&types, map.types[1]))
        .unwrap_or_default()
}

/// Whether Linux follows an address in the values of a map of this plan.
fn follows(plan: &Prepared<'_>, map: &Map) -> bool {
    let value = map.types[1];
    if map.layout.kind != maps::TASK_STORAGE {
        return false;
    }
    if !map.fields.is_empty() || value == 0 {
        return map.fields.has(FieldKind::UserPage);
    }
    let types = plan.btf_bytes().map(Btf::parse);
    !matches!(types, Some(Ok(types)) if !follows_addresses(&types, value))
}

/// The type information that existing pinned maps already use. A list, a
/// tree or a pointer to an object works only with programs that have the very
/// same one, not a copy of it.
fn pinned_types(plan: &Prepared<'_>) -> Result<Option<OwnedFd>, Error> {
    let mut found: Option<(NonZeroU32, OwnedFd)> = None;
    for (name, map) in &plan.inventory().maps {
        let inner = map
            .inner
            .as_ref()
            .is_some_and(|map| map.fields.has_own_types());
        let own = inner || map.fields.has_own_types();
        let Some(path) = plan.pins.get(name).filter(|_| own) else {
            continue;
        };
        let pinned = match sys::pinned_map(path, map.layout.flags).and_then(MapData::from_fd) {
            Ok(pinned) => pinned,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(map_error(name, error)),
        };
        if inner {
            // Linux does not tell which type information it is.
            let error = io::Error::new(io::ErrorKind::InvalidData, OUTER_OBJECT);
            return Err(map_error(name, error));
        }
        let types = same_types(plan, &pinned, found.as_ref().map(|(id, _)| *id));
        if let Some(types) = types.map_err(|error| map_error(name, error))? {
            found = Some(types);
        }
    }
    Ok(found.map(|(_, types)| types))
}

/// Get the type information of a pinned map if it is that of this object.
/// `None` if it is the one that was found before.
fn same_types(
    plan: &Prepared<'_>,
    pinned: &MapData,
    before: Option<NonZeroU32>,
) -> io::Result<Option<(NonZeroU32, OwnedFd)>> {
    let other = |reason| io::Error::new(io::ErrorKind::InvalidData, reason);
    let id = pinned.types_id()?.ok_or_else(|| other(OTHER_OBJECT))?;
    match before {
        Some(before) if before == id => return Ok(None),
        Some(_) => return Err(other("pinned maps with objects come from different loads")),
        None => {}
    }
    let types = maps::types_by_id(id, plan.token.as_ref().map(AsFd::as_fd))?;
    if plan.btf_bytes() != Some(&sys::types::read(types.as_fd())?) {
        return Err(other(OTHER_OBJECT));
    }
    Ok(Some((id, types)))
}

/// Why a pinned map with objects of a program cannot be used.
const OTHER_OBJECT: &str =
    "a pinned map with objects of a program can be used only by the same object file";

/// Why a pinned map of maps with objects of a program cannot be used.
const OUTER_OBJECT: &str =
    "a pinned map of maps with objects of a program cannot be opened by another load";

/// Check that a pinned map is in the hardware of this interface, or in none.
/// The number of an interface means something only in its network namespace.
fn same_hardware(map: &MapData, interface: Option<NonZeroU32>) -> io::Result<()> {
    let info = map.info()?;
    let namespace = interface.map(|_| Namespace::current()).transpose()?;
    if (info.interface, info.namespace) == (interface, namespace) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the pinned map is not in the hardware of the same interface",
        ))
    }
}

fn instantiate(
    plan: &Prepared<'_>,
    name: &str,
    mut declaration: Map,
    btf: Option<&OwnedFd>,
    rights: &Rights,
) -> Result<(MapData, bool), Rejection> {
    let token = plan.token.as_ref().map(AsFd::as_fd);

    // A program writes its events into the buffer of its own CPU. Only the
    // loader knows how many there are.
    if declaration.layout.kind == PERF_EVENT_ARRAY && declaration.layout.max_entries == 0 {
        declaration.layout.max_entries = maps::cpu_slots()?;
    }
    declaration.layout = maps::with_whole_page(declaration.layout)?;
    let layout = declaration.layout;
    let start = arena::Start::of(&declaration, plan.initial_value(name))?;
    if let Some(path) = plan.pins.get(name) {
        match sys::pinned_map(path, layout.flags).and_then(MapData::from_fd) {
            Ok(map) => {
                layout
                    .check(map.spec().layout, Capacity::Exact)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                same_hardware(&map, declaration.interface)?;
                let expected = expected_fields(plan, &declaration);
                map.check_fields(&expected, token)?;
                if let Some(token) = token {
                    map.learn(token);
                }
                if let Some(start) = &start {
                    arena::reuse(&map, start)?;
                }
                return Ok((map, false));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    let example = declaration
        .inner
        .as_ref()
        .map(|inner| inner_map(inner, btf, token))
        .transpose()?;
    let example = example.as_ref().map(AsFd::as_fd);
    let room = match &start {
        Some(start) if start.address.is_none() => Some(arena::reserve(layout.max_entries)?),
        _ => None,
    };
    if let Some(room) = &room {
        declaration.extra = room.as_ptr() as u64;
    }
    let owner = rights.owner(name);
    let map = sys::create(name, &declaration, btf, example, owner, token)?;
    let map = MapData::from_fd(map)?;
    map.declared(follows(plan, &declaration));
    let value = plan.initial_value(name);
    if let Some(start) = &start {
        arena::open(&map, room, start, value.unwrap_or_default())?;
    } else if let Some(value) = value {
        map.update(&0u32.to_ne_bytes(), value, Update::Any)?;
    }
    if declaration.section == MapSection::Rodata || rights.is_signed(name) {
        sys::freeze(map.as_fd())?;
    }
    Ok((map, true))
}

impl Prepared<'_> {
    /// Create data maps and stage linked programs. Verify each entry with
    /// [`crate::program::Hook::load`] or [`crate::program::Hook::install`].
    ///
    /// Callers serialize changes to pin paths. Existing pins must match
    /// type, widths, flags, capacity and the places of timers, locks, work
    /// and pointers, and the interface of a map in hardware. Linux does not
    /// tell the NUMA node of a map, so only its presence is compared. A map
    /// with a list, a tree or a pointer to an object of a program works only
    /// with the object file that created it, and all such maps have to come
    /// from one load. The chosen path establishes map identity. Validate the
    /// meaning of retained data separately.
    ///
    /// # Errors
    ///
    /// Returns license, configuration, BTF or map errors. New pins are
    /// published after all maps exist. A failed publication attempts to
    /// remove pins made by that load, never pre-existing pins.
    pub fn load(&self) -> Result<Object, Error> {
        let mut rights = self.rights()?;
        let mut paths = BTreeSet::new();
        for (name, decl) in &self.inventory().maps {
            if let Some(path) = self.pins.get(name) {
                if !paths.insert(path) {
                    return Err(Error::Pin(name.clone()));
                }
            } else if decl.pin_by_name {
                return Err(Error::Pin(name.clone()));
            }
        }
        if self.license().is_none() && self.programs().len() > 0 {
            return Err(Error::License);
        }
        let needs_types = self
            .inventory()
            .maps
            .values()
            .flat_map(|map| [Some(map.types), map.inner.map(|inner| inner.types)])
            .flatten()
            .any(|types| types != [0; 2])
            || !self.inventory().structures.is_empty()
            || self.initial_value(object::SECTION).is_some()
            || self.programs().any(|(_, p)| !p.function_info().is_empty());
        let token = self.token.as_ref().map(AsFd::as_fd);
        let btf = if needs_types {
            let types = match pinned_types(self)? {
                Some(types) => Some(types),
                None => self
                    .btf_bytes()
                    .map(|bytes| sys::load_types(bytes, token))
                    .transpose()
                    .map_err(Error::Btf)?,
            };
            types.map(Arc::new)
        } else {
            None
        };
        let mut maps = BTreeMap::new();
        let mut pending = Vec::new();

        // A new arena must not take the address of a pinned one.
        let (pinned, others): (Vec<_>, Vec<_>) = self
            .inventory()
            .maps
            .iter()
            .partition(|(name, _)| self.pins.contains_key(*name));
        for (name, &declaration) in pinned.into_iter().chain(others) {
            let (map, new) = instantiate(self, name, declaration, btf.as_deref(), &rights)
                .map_err(|err| map_error(name, err))?;
            if let Some(path) = self.pins.get(name).filter(|_| new) {
                pending.push((name.as_str(), path.as_path(), map.clone()));
            }
            maps.insert(name.clone(), map);
        }
        publish(&pending)?;
        let resources = Arc::new(Resources {
            maps: maps.clone(),
            btf: btf.clone(),
            license: self.license().unwrap_or_default().to_owned(),
            token: self.token.clone(),
        });
        let programs = self
            .programs
            .iter()
            .map(|(name, code)| {
                let sealed = rights.sealed.remove(name);
                (
                    name.clone(),
                    Program::new(name, code.clone(), sealed, resources.clone()),
                )
            })
            .collect();
        Ok(Object {
            maps,
            programs,
            pinned: self.pins.keys().cloned().collect(),
            inner: self
                .inventory()
                .maps
                .iter()
                .filter_map(|(name, map)| Some((name.clone(), map.inner?)))
                .collect(),
            structures: self.inventory().structures.clone(),
            btf,
            token: self.token.clone(),
        })
    }
}

fn publish(pending: &[(&str, &Path, MapData)]) -> Result<(), Error> {
    for (i, (name, path, map)) in pending.iter().enumerate() {
        if let Err(error) = map.pin(path) {
            for (_, path, previous) in &pending[..i] {
                if sys::pinned_map(path, previous.spec().layout.flags)
                    .and_then(MapData::from_fd)
                    .is_ok_and(|live| live.id() == previous.id())
                {
                    let _ = std::fs::remove_file(path);
                }
            }
            return Err(map_error(name, error));
        }
    }
    Ok(())
}
