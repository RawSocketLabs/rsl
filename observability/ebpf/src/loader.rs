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
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;
use std::sync::Arc;

use crate::image::{Map, MapSection, Prepared};
use crate::maps::Capacity;
use crate::program::{Program, Rejection};
use crate::sys;

mod events;
mod maps;
mod modules;
mod stacks;
pub use events::{EventError, Events};
pub use maps::{
    Array, HashMap, MapData, PerCpuCounters, ProgramTable, RingMap, Update, check_ring, counter,
    pinned_map, typed_pin,
};
pub use modules::ModuleTypes;
pub use stacks::StackTraces;

/// A failed object instantiation. Verification happens later, per program.
#[derive(Debug, thiserror::Error)]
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

    /// Creation, reuse, initialization or pinning failed.
    #[error("opening map {name}: {source}")]
    Map {
        /// Logical map name.
        name: String,

        /// Kernel or layout error.
        source: io::Error,
    },

    /// Generated bindings could not take a map from the loaded object.
    #[error(transparent)]
    Take(#[from] TakeError<'static>),
}

/// Object resources retained for every deferred verification. Keeping
/// these separate from the public map table prevents descriptor reuse
/// after a caller takes and drops a map.
pub(crate) struct Resources {
    /// All live map descriptors used by instruction relocations.
    pub maps: BTreeMap<String, MapData>,

    /// Local type information, if required.
    pub btf: Option<OwnedFd>,

    /// License passed to `BPF_PROG_LOAD`.
    pub license: CString,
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
}

impl Object {
    /// Borrow a map still present in the public table.
    #[must_use]
    pub fn map(&self, name: &str) -> Option<&MapData> {
        self.maps.get(name)
    }

    /// Check the kind, widths and flags of an opened map against an
    /// object declaration before taking it. Capacity can be overridden
    /// by the loader. The handle stays in the object on either outcome.
    ///
    /// # Errors
    ///
    /// Reports absent maps and the first incompatible property.
    pub fn check_map<'a>(
        &self,
        name: &'a str,
        declaration: crate::maps::Layout,
    ) -> Result<(), TakeError<'a>> {
        let map = self.map(name).ok_or(TakeError::Missing(name))?;
        declaration
            .check(map.spec().layout, Capacity::Existing)
            .map_err(|e| TakeError::Invalid(name, io::Error::new(io::ErrorKind::InvalidData, e)))
    }

    /// Remove a public map handle. Deferred program verification retains
    /// the original backing map.
    pub fn take_map(&mut self, name: &str) -> Option<MapData> {
        self.maps.remove(name)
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
pub enum TakeError<'a> {
    /// No such map remains in this object.
    #[error("missing eBPF map {0}")]
    Missing(&'a str),

    /// The map could not be converted to the requested type.
    #[error("opening eBPF map {0}: {1}")]
    Invalid(&'a str, #[source] io::Error),
}

/// Take a map once. A failed type conversion leaves the map available.
///
/// # Errors
///
/// Returns the name and reason for a failed lookup or conversion.
pub fn take<'a, M: TryFrom<MapData, Error = io::Error>>(
    object: &mut Object,
    name: &'a str,
) -> Result<M, TakeError<'a>> {
    let map = object.map(name).ok_or(TakeError::Missing(name))?;
    let typed = M::try_from(map.clone()).map_err(|e| TakeError::Invalid(name, e))?;
    object.maps.remove(name);
    Ok(typed)
}

fn map_error(name: &str, source: io::Error) -> Error {
    Error::Map {
        name: name.into(),
        source,
    }
}

fn instantiate(
    plan: &Prepared<'_>,
    name: &str,
    declaration: Map,
    btf: Option<&OwnedFd>,
) -> io::Result<(MapData, bool)> {
    let layout = declaration.layout;
    if let Some(path) = plan.pins.get(name) {
        match sys::pinned_map(path, layout.flags).and_then(MapData::from_fd) {
            Ok(map) => {
                layout
                    .check(map.spec().layout, Capacity::Exact)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                return Ok((map, false));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    let map = MapData::from_fd(sys::create(name, declaration, btf)?)?;
    if let Some(value) = plan.initial_value(name) {
        map.update(&0u32.to_ne_bytes(), value, Update::Any)?;
    }
    if declaration.section == MapSection::Rodata {
        sys::freeze(map.as_fd())?;
    }
    Ok((map, true))
}

impl Prepared<'_> {
    /// Create data maps and stage linked programs. Verify each entry with
    /// [`crate::program::Hook::load`] or [`crate::program::Hook::install`].
    ///
    /// Callers serialize changes to pin paths. Existing pins must match
    /// type, widths, flags and capacity. The chosen path establishes map
    /// identity. Validate the meaning of retained data separately.
    ///
    /// # Errors
    ///
    /// Returns license, configuration, BTF or map errors. New pins are
    /// published after all maps exist. A failed publication attempts to
    /// remove pins made by that load, never pre-existing pins.
    pub fn load(&self) -> Result<Object, Error> {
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
            .any(|map| map.types != [0; 2])
            || self.programs().any(|(_, p)| !p.function_info().is_empty());
        let btf = if needs_types {
            self.btf_bytes()
                .map(sys::load_types)
                .transpose()
                .map_err(Error::Btf)?
        } else {
            None
        };
        let mut maps = BTreeMap::new();
        let mut pending = Vec::new();
        for (name, &declaration) in &self.inventory().maps {
            let (map, new) = instantiate(self, name, declaration, btf.as_ref())
                .map_err(|err| map_error(name, err))?;
            if let Some(path) = self.pins.get(name).filter(|_| new) {
                pending.push((name.as_str(), path.as_path(), map.clone()));
            }
            maps.insert(name.clone(), map);
        }
        publish(&pending)?;
        let resources = Arc::new(Resources {
            maps: maps.clone(),
            btf,
            license: self.license().unwrap_or_default().to_owned(),
        });
        let programs = self
            .programs
            .iter()
            .map(|(name, code)| {
                (
                    name.clone(),
                    Program::new(name, code.clone(), resources.clone()),
                )
            })
            .collect();
        Ok(Object {
            maps,
            programs,
            pinned: self.pins.keys().cloned().collect(),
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
