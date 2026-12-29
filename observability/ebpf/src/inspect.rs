//! Find what is loaded, see where it runs and how much it costs, and recover
//! tracing links by their identity.
//!
//! | You want | Call |
//! |---|---|
//! | Every program, map or link of the system | [`programs`], [`maps`], [`links`] |
//! | One of them by its ID | [`program`], [`map`], [`link`] |
//! | Facts about a program | [`ProgramFd::info`], [`ProgramFd::functions`], [`ProgramFd::translated`] |
//! | Facts about a map | [`MapData::spec`], [`MapData::info`] |
//! | Type information by its ID | [`types`]. To find that of a module, see [`ModuleTypes`](crate::loader::ModuleTypes) |
//! | Where a link attaches | [`Link::info`] |
//! | The programs at one place | [`attached`], [`effective`] |
//! | The structures of functions at one cgroup | [`attached_structures`], [`effective_structures`] |
//! | How often a program ran | [`measure_runtime`], [`ProgramFd::stats`] |
//! | What a program wrote | [`ProgramFd::output`], [`ProgramFd::follow`] |
//! | A program behind a perf event | [`opened`] |
//!
//! ```no_run
//! use rsl_ebpf::inspect;
//!
//! for program in inspect::programs() {
//!     let info = program?.info()?;
//!     println!("{} {} {:?}", info.id, info.name, info.kind);
//! }
//! # Ok::<_, std::io::Error>(())
//! ```
//!
//! Finding objects needs `CAP_SYS_ADMIN`. An application that only watches
//! its own programs already has their descriptors and needs no search.

use std::io;
use std::num::{NonZeroU32, NonZeroU64};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd, RawFd};
use std::path::Path;
use std::time::{Duration, Instant};

use btf::Btf;

use crate::loader::MapData;
use crate::program::{Link, ProgramFd, retry_busy};
use crate::sys::link::{self as links_of, Target as Place};
use crate::sys::query::{self, Kind};
use crate::sys::{self, Buffer, invalid, types as kernel_types};
use crate::uapi::AttachType;

mod attachment;
mod map;
mod program;
pub use attachment::{
    Attachment, IteratorScope, LinkInfo, Opened, ProbedAddress, ProbedFunction, TracedFunction,
};
pub use map::MapInfo;
pub use program::{LoadedFunction, Namespace, Output, ProgramInfo, SourceLine, Target};

/// Walk over the objects of one kind. Opening an object keeps it, so each
/// answer describes something that still exists.
struct Objects<T> {
    /// What to look for.
    kind: Kind,

    /// The last ID, or `None` after the end or an error.
    last: Option<u32>,

    /// Give the descriptor its type.
    wrap: fn(OwnedFd) -> io::Result<T>,
}

impl<T> Objects<T> {
    const fn new(kind: Kind, wrap: fn(OwnedFd) -> io::Result<T>) -> Self {
        Self {
            kind,
            last: Some(0),
            wrap,
        }
    }
}

/// Linux says these for an object that ended after its ID was found, and for
/// a link that is not complete yet.
fn absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::WouldBlock
    )
}

impl<T> Iterator for Objects<T> {
    type Item = io::Result<T>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let last = self.last.take()?;
            let id = match query::next(self.kind, last) {
                Ok(id) => id?.get(),
                Err(error) => return Some(Err(error)),
            };
            self.last = Some(id);
            match query::open(self.kind, id) {
                Err(error) if absent(&error) => {}
                result => return Some(result.and_then(self.wrap)),
            }
        }
    }
}

/// Every loaded program, in the order of the IDs. Programs that come or go
/// during the walk can be missing.
///
/// # Errors
///
/// An item is an error if the program cannot be opened. If the search itself
/// fails, as without `CAP_SYS_ADMIN`, that error is the last item.
pub fn programs() -> impl Iterator<Item = io::Result<ProgramFd>> {
    Objects::new(Kind::Program, |fd| Ok(ProgramFd(fd)))
}

/// Every map, as [`programs`] does it.
///
/// # Errors
///
/// As for [`programs`].
pub fn maps() -> impl Iterator<Item = io::Result<MapData>> {
    Objects::new(Kind::Map, MapData::from_fd)
}

/// Every link, as [`programs`] does it. While you hold one, its program stays
/// attached.
///
/// # Errors
///
/// As for [`programs`].
pub fn links() -> impl Iterator<Item = io::Result<Link>> {
    Objects::new(Kind::Link, |fd| Ok(Link(fd)))
}

/// Open the program with this ID.
///
/// # Errors
///
/// Reports `NotFound` if there is none, and other kernel errors.
pub fn program(id: u32) -> io::Result<ProgramFd> {
    query::open(Kind::Program, id).map(ProgramFd)
}

/// Open the map with this ID.
///
/// # Errors
///
/// Reports `NotFound` if there is none, and other kernel errors.
pub fn map(id: u32) -> io::Result<MapData> {
    MapData::from_fd(query::open(Kind::Map, id)?)
}

/// Open the map with this ID so that this process cannot change it by mistake.
///
/// # Errors
///
/// As for [`map`].
pub fn map_read_only(id: u32) -> io::Result<MapData> {
    MapData::from_fd(query::open_with(Kind::Map, id, sys::READ_ONLY)?)
}

/// Open the link with this ID.
///
/// # Errors
///
/// Reports `NotFound` if there is none, and other kernel errors.
pub fn link(id: u32) -> io::Result<Link> {
    query::open(Kind::Link, id).map(Link)
}

/// Copy the type information with this ID, for [`btf::Btf::parse`]. The one of
/// a module needs [`btf::Btf::parse_split`].
///
/// # Errors
///
/// Reports `NotFound` if there is none, and other kernel errors.
pub fn types(id: NonZeroU32) -> io::Result<Vec<u8>> {
    kernel_types::read(kernel_types::by_id(id, None)?.as_fd())
}

/// A place that has a list of programs.
#[derive(Clone, Copy, Debug)]
pub enum At<'a> {
    /// An interface in the current network namespace, for TCX and netkit. For
    /// netkit it is the primary one, also to see the programs of the peer.
    Interface(NonZeroU32),

    /// The open directory of a cgroup, a network namespace, a socket map or an
    /// infrared receiver.
    File(BorrowedFd<'a>),
}

/// The programs at one place.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct Attached {
    /// The programs. For an interface this is the order in which they run.
    pub programs: Vec<AttachedProgram>,

    /// Changes whenever the list does, for
    /// [`AttachOptions::revision`](crate::program::AttachOptions). `None` if
    /// this place or kernel does not count changes.
    pub revision: Option<NonZeroU64>,

    /// How a cgroup shares this hook with the groups in it, as
    /// `BPF_F_ALLOW_OVERRIDE` (1) and `BPF_F_ALLOW_MULTI` (2). Always zero for
    /// [`AttachType::LsmCgroup`], where each security hook has its own in
    /// [`AttachedProgram::flags`].
    pub flags: u32,
}

/// One entry of [`Attached`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AttachedProgram {
    /// ID of the program.
    pub program: u32,

    /// ID of its link. Only interfaces tell it, and only for a program that
    /// has a link.
    pub link: Option<NonZeroU32>,

    /// As [`Attached::flags`], for the security hook of this program. Always
    /// zero for other hooks.
    pub flags: u32,
}

/// Is this the kind of place that the hook belongs to? The kernel would take a
/// descriptor for an interface.
fn place(at: At<'_>, kind: AttachType) -> io::Result<Place<'_>> {
    use AttachType as T;
    let interface = matches!(
        kind,
        T::TcxIngress | T::TcxEgress | T::NetkitPrimary | T::NetkitPeer
    );
    match (at, interface) {
        (At::Interface(index), true) => Ok(Place::Interface(index)),
        (At::File(fd), false) => Ok(Place::Descriptor(fd)),
        (At::File(_), true) => Err(invalid("this hook belongs to an interface")),
        (At::Interface(_), false) => Err(invalid("this hook does not belong to an interface")),
    }
}

/// List the programs that someone attached at one place.
///
/// ```no_run
/// use std::num::NonZeroU32;
///
/// use rsl_ebpf::inspect::{self, At};
/// use rsl_ebpf::uapi::AttachType;
///
/// # fn show(interface: NonZeroU32) -> std::io::Result<()> {
/// let chain = inspect::attached(At::Interface(interface), AttachType::TcxIngress)?;
/// for entry in chain.programs {
///     println!("{}", inspect::program(entry.program)?.info()?.name);
/// }
/// # Ok(())
/// # }
/// ```
///
/// For a cgroup these are the ones of this group alone, see [`effective`].
/// [`AttachType::LsmCgroup`] gives the programs of all security hooks together.
/// XDP programs are not in such a list. Look for [`Attachment::Xdp`] among the
/// [`links`].
///
/// # Errors
///
/// Rejects a hook that belongs to another kind of place. Returns kernel
/// errors, `InvalidInput` for a hook without a list. Needs `CAP_NET_ADMIN`.
pub fn attached(at: At<'_>, kind: AttachType) -> io::Result<Attached> {
    let chain = query::attached(place(at, kind)?, kind, 0, false)?;
    Ok(Attached {
        programs: (chain.programs.into_iter())
            .map(|entry| AttachedProgram {
                program: entry.id,
                link: NonZeroU32::new(entry.link),
                flags: entry.flags,
            })
            .collect(),
        revision: NonZeroU64::new(chain.revision),
        flags: chain.flags,
    })
}

/// IDs of the programs that run for the members of a cgroup, in this order.
/// They belong to this group and those above it.
///
/// # Errors
///
/// Returns kernel errors, `InvalidInput` for a hook of another place.
pub fn effective(cgroup: BorrowedFd<'_>, kind: AttachType) -> io::Result<Vec<u32>> {
    let chain = query::attached(place(At::File(cgroup), kind)?, kind, 0, true)?;
    Ok(chain.programs.into_iter().map(|entry| entry.id).collect())
}

/// The structures of functions that someone attached to one cgroup.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct AttachedStructures {
    /// IDs of the maps with the structures, in the order in which they run.
    pub maps: Vec<u32>,

    /// Changes whenever the list does, for
    /// [`AttachOptions::revision`](crate::program::AttachOptions).
    pub revision: Option<NonZeroU64>,
}

/// List the structures of one kind that someone attached to a cgroup with
/// [`StructOps::attach_to`](crate::program::StructOps::attach_to). `kernel`
/// has the kernel's own types.
///
/// ```no_run
/// use std::os::fd::AsFd;
///
/// use rsl_ebpf::{btf::Btf, inspect};
///
/// # fn show(cgroup: &std::fs::File, kernel: &Btf<'_>) -> std::io::Result<()> {
/// let list = inspect::attached_structures(cgroup.as_fd(), "bpf_tcp_ops", kernel)?;
/// for map in list.maps {
///     let map = inspect::map(map)?;
///     println!("{}", String::from_utf8_lossy(map.spec().name));
/// }
/// # Ok(())
/// # }
/// ```
///
/// These are the ones of this group alone, see [`effective_structures`].
///
/// # Errors
///
/// Reports `NotFound` if the kernel has no such structure or it is not one for
/// cgroups. Needs Linux 7.4 and `CAP_NET_ADMIN`.
pub fn attached_structures(
    cgroup: BorrowedFd<'_>,
    structure: &str,
    kernel: &Btf<'_>,
) -> io::Result<AttachedStructures> {
    let chain = structures(cgroup, structure, kernel, false)?;
    Ok(AttachedStructures {
        maps: chain.programs.into_iter().map(|entry| entry.id).collect(),
        revision: NonZeroU64::new(chain.revision),
    })
}

/// IDs of the maps with the structures that work for the members of a cgroup,
/// in this order. They belong to this group and those above it.
///
/// # Errors
///
/// As for [`attached_structures`].
pub fn effective_structures(
    cgroup: BorrowedFd<'_>,
    structure: &str,
    kernel: &Btf<'_>,
) -> io::Result<Vec<u32>> {
    let chain = structures(cgroup, structure, kernel, true)?;
    Ok(chain.programs.into_iter().map(|entry| entry.id).collect())
}

/// Ask for the structures of the kind with this name.
fn structures(
    cgroup: BorrowedFd<'_>,
    structure: &str,
    kernel: &Btf<'_>,
    effective: bool,
) -> io::Result<query::Chain> {
    let kind = kernel
        .unique_struct(structure)
        .map_err(|error| io::Error::new(io::ErrorKind::NotFound, error))?;
    let place = Place::Descriptor(cgroup);
    query::attached(place, AttachType::StructOps, kind.id(), effective)
}

/// Ask what program runs through a descriptor of a process. This finds what
/// has no link: programs that a tool attached to a tracepoint or probe with
/// `ioctl` on a perf event. It also works for links of raw tracepoints.
///
/// # Errors
///
/// Reports `NotFound` for an unknown process or an event without a program,
/// `Unsupported` for a sampling program or a descriptor of something else, and
/// other kernel errors. Needs `CAP_SYS_ADMIN`.
pub fn opened(process: NonZeroU32, descriptor: RawFd) -> io::Result<Opened> {
    let descriptor = u32::try_from(descriptor).map_err(|_| invalid("negative descriptor"))?;
    query::opened(process.get(), descriptor).map(attachment::opened)
}

/// Linux counts the run time of all programs while this exists.
#[must_use = "dropping this ends the measurement"]
#[derive(Debug)]
pub struct RuntimeMeasurement {
    /// Closing this ends the measurement.
    _fd: OwnedFd,
}

/// Count how often and how long each program runs, until the result is
/// dropped. Read the numbers with [`ProgramFd::stats`]. This costs every run
/// of every program some time.
///
/// The administrator can also turn this on with the setting
/// `kernel.bpf_stats_enabled`.
///
/// # Errors
///
/// Returns kernel errors. Needs `CAP_SYS_ADMIN`.
pub fn measure_runtime() -> io::Result<RuntimeMeasurement> {
    Ok(RuntimeMeasurement {
        _fd: query::enable_statistics()?,
    })
}

/// A program descriptor independent of the lifetime of its original loader
/// or link. Holding this keeps the program loaded but does not attach it.
#[derive(Debug)]
pub struct Observer(OwnedFd);

/// Counters sampled by a single `BPF_OBJ_GET_INFO_BY_FD` call. Runtime
/// accounting may be disabled separately by the kernel administrator.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Stats {
    /// Identity for comparing samples across reloads.
    pub id: u32,

    /// Time attributed to this program while runtime accounting was enabled.
    pub runtime: Duration,

    /// Number of executions while runtime accounting was enabled.
    pub runs: u64,

    /// Kernel recursion skips. None if this kernel did not supply the field.
    pub recursion_misses: Option<u64>,
}

impl Observer {
    /// Retain an independent handle on a loaded program.
    ///
    /// # Errors
    ///
    /// Returns the OS error if the descriptor cannot be duplicated.
    pub fn new(fd: &ProgramFd) -> io::Result<Self> {
        Ok(Self(fd.as_fd().try_clone_to_owned()?))
    }

    /// Open exactly the program behind a pinned link. The link stays open
    /// across the program lookup so the ID cannot be recycled in between.
    ///
    /// # Errors
    ///
    /// Fails if the link cannot be opened or inspected, or its program cannot be acquired
    /// by ID.
    pub fn from_link(path: impl AsRef<Path>) -> io::Result<Self> {
        let link = Link::open(path)?;
        Ok(Self(query::open(Kind::Program, link.program_id()?)?))
    }

    /// Sample this program without enumerating other programs.
    ///
    /// # Errors
    ///
    /// Returns the kernel error if program information cannot be read.
    pub fn stats(&self) -> io::Result<Stats> {
        let (info, written) = sys::info::<232>(self.0.as_fd(), 208)?;
        Ok(program::stats(&info, written))
    }
}

/// Expected identity for a pinned tracing program. Use the live program
/// ID when available. After a restart resolve the expected BTF target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expected {
    /// Match the kernel program ID.
    Program(u32),

    /// Match the kernel function's BTF type ID.
    Target(u32),
}

/// Whether a pinned link belongs to the supplied program.
#[derive(Debug)]
pub enum State {
    /// No link is installed. The retained, verified program can be reattached.
    Missing(TracingProgram),

    /// An installed tracing link belongs to this exact program.
    Attached,

    /// The pin or link disagrees with the expected identity.
    Conflict,
}

/// A tracing program verified on the descriptor used to reattach it.
#[derive(Debug)]
pub struct TracingProgram {
    /// Open program handle retained across the identity check.
    fd: OwnedFd,

    /// Verified kernel program ID used for link comparisons.
    id: u32,
}

/// Retain telemetry on this verified program without attaching it or
/// looking it up again. A subsequent attachment uses the same counters.
impl From<TracingProgram> for Observer {
    fn from(program: TracingProgram) -> Self {
        Self(program.fd)
    }
}

impl TracingProgram {
    /// Open a program pin and verify its type and identity on the same FD.
    /// Returns None for an incompatible program. A missing pin is an I/O error.
    ///
    /// # Errors
    ///
    /// Fails if the path cannot be opened or the program cannot be queried.
    pub fn open(path: &Path, expected: Expected) -> io::Result<Option<Self>> {
        let fd = sys::pinned(path, "prog_type:")?;
        let (info, written) = sys::info::<232>(fd.as_fd(), 8)?;
        Ok(matches_tracing(&info, written, expected).then(|| Self {
            fd,
            id: info.word(4),
        }))
    }

    /// Compare a link pin to this program. The caller serializes pin changes.
    ///
    /// # Errors
    ///
    /// Returns path or kernel errors. A missing path yields [`State::Missing`].
    pub fn state(self, link: &Path) -> io::Result<State> {
        match link.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(State::Missing(self)),
            Err(e) => return Err(e),
            Ok(meta) if !meta.is_file() => return Ok(State::Conflict),
            Ok(_) => {}
        }
        let link = match Link::open(link) {
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                return Ok(State::Conflict);
            }
            result => result?,
        };
        let (info, _) = sys::info::<16>(link.as_fd(), 12)?;
        Ok(if info.word(0) == 2 && info.word(8) == self.id {
            State::Attached
        } else {
            State::Conflict
        })
    }

    /// Reattach the verified program to its original target and pin the
    /// resulting link. Never replace an existing pin.
    ///
    /// # Errors
    ///
    /// Returns an attachment or pinning error. A failed pin releases the link.
    pub fn reconnect(self, path: &Path, deadline: Instant) -> io::Result<()> {
        let attached = retry_busy(deadline, || links_of::trace(self.fd.as_fd(), None, 0))?;
        sys::pin(attached.as_fd(), path)
    }
}

fn matches_tracing(info: &Buffer<232>, written: u32, expected: Expected) -> bool {
    written >= 228
        && info.word(0) == 26
        && info.word(4) != 0
        && match expected {
            Expected::Program(id) => id != 0 && info.word(4) == id,
            Expected::Target(id) => id != 0 && info.word(224) == id,
        }
}

/// Read a return probe's missed-instance count for one known program.
/// Missing fields and identity mismatches yield `None`.
///
/// # Errors
///
/// Returns a pin or kernel query error.
pub fn probe_missed(pin: &Path, program: u32) -> io::Result<Option<u64>> {
    let link = Link::open(pin)?;
    let (info, written) = sys::info::<56>(link.as_fd(), 12)?;
    Ok(return_misses(&info, written, program))
}

fn return_misses(info: &Buffer<56>, written: u32, program: u32) -> Option<u64> {
    (written >= 56
        && program != 0
        && info.word(0) == 7
        && info.word(8) == program
        && info.word(16) == 4)
        .then(|| info.wide(48))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracing_pins_must_match_kind_and_requested_identity() {
        let mut info = Buffer([0; 232]);
        info.0[0..4].copy_from_slice(&26u32.to_ne_bytes());
        info.0[4..8].copy_from_slice(&12u32.to_ne_bytes());
        info.0[224..228].copy_from_slice(&5u32.to_ne_bytes());
        for expected in [Expected::Program(12), Expected::Target(5)] {
            assert!(matches_tracing(&info, 228, expected));
            assert!(!matches_tracing(&info, 227, expected));
        }
        assert!(!matches_tracing(&info, 228, Expected::Program(5)));
        assert!(!matches_tracing(&info, 228, Expected::Target(12)));
        info.0[..4].fill(0);
        assert!(!matches_tracing(&info, 228, Expected::Program(12)));
    }

    #[test]
    fn wrong_or_short_link_info_never_counts_as_zero_misses() {
        let mut info = Buffer([0; 56]);
        info.0[..4].copy_from_slice(&7u32.to_ne_bytes());
        info.0[8..12].copy_from_slice(&42u32.to_ne_bytes());
        info.0[16..20].copy_from_slice(&4u32.to_ne_bytes());
        assert_eq!(return_misses(&info, 56, 42), Some(0));
        info.0[48..56].copy_from_slice(&9u64.to_ne_bytes());
        assert_eq!(return_misses(&info, 56, 42), Some(9));
        assert_eq!(return_misses(&info, 55, 42), None);
        assert_eq!(return_misses(&info, 56, 41), None);
        info.0[16..20].fill(0);
        assert_eq!(return_misses(&info, 56, 42), None);
    }

    #[test]
    fn nul_in_pin_fails_before_syscall() {
        let result = Link::open("bad\0pin");
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }
}
