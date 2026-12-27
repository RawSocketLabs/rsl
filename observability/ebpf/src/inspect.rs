//! Read-only program telemetry and identity-checked tracing link recovery.
//!
//! Query program IDs directly while the associated link is held. This
//! avoids enumerating every program on a host and does not keep a link
//! attached after its owner releases it.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

use aya::programs::links::{FdLink, LinkError, LinkType, PinnedLink};
use aya::programs::{ProgramError, ProgramFd};
use aya::sys::SyscallError;
use aya_obj::generated::{
    bpf_attr, bpf_cmd, bpf_link_info, bpf_link_type, bpf_perf_event_type, bpf_prog_info,
    bpf_prog_type,
};

use crate::program::retry_busy;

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
    pub fn new(fd: &ProgramFd) -> Result<Self, ProgramError> {
        Ok(Self(fd.as_fd().try_clone_to_owned()?))
    }

    /// Open exactly the program behind a pinned link. The link stays open
    /// across the program lookup so the ID cannot be recycled in between.
    ///
    /// # Errors
    ///
    /// Fails if the link cannot be opened or inspected, or its program cannot be acquired
    /// by ID.
    pub fn from_link(path: impl AsRef<Path>) -> Result<Self, LinkError> {
        let link = FdLink::from(PinnedLink::from_pin(path)?);
        let id = link.info()?.program_id();

        // SAFETY: All unused fields of the Linux union must be zero.
        let mut get: bpf_attr = unsafe { std::mem::zeroed() };
        get.__bindgen_anon_6.__bindgen_anon_1.prog_id = id;

        // SAFETY: BPF_PROG_GET_FD_BY_ID takes a scalar id and returns a
        // new owned descriptor on success.
        let fd = unsafe {
            OwnedFd::from_raw_fd(call(
                bpf_cmd::BPF_PROG_GET_FD_BY_ID,
                &mut get,
                "bpf_prog_get_fd_by_id",
            )?)
        };
        Ok(Self(fd))
    }

    /// Sample this program without enumerating other programs.
    ///
    /// # Errors
    ///
    /// Returns the kernel error if program information cannot be read.
    pub fn stats(&self) -> Result<Stats, ProgramError> {
        let (info, written) = program_info(self.0.as_fd())?;
        let end = core::mem::offset_of!(bpf_prog_info, recursion_misses) + size_of::<u64>();
        Ok(Stats {
            id: info.id,
            runtime: Duration::from_nanos(info.run_time_ns),
            runs: info.run_cnt,
            recursion_misses: (written >= end).then_some(info.recursion_misses),
        })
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
    pub fn open(path: &Path, expected: Expected) -> Result<Option<Self>, ProgramError> {
        let fd = get(path)?;
        let (info, written) = program_info(fd.as_fd())?;
        Ok(matches_tracing(&info, written, expected).then_some(Self { fd, id: info.id }))
    }

    /// Compare a link pin to this program. The caller serializes pin changes.
    ///
    /// # Errors
    ///
    /// Reports errors inspecting the path or reading the pinned link. A missing path
    /// returns [`State::Missing`].
    pub fn state(self, link: &Path) -> Result<State, LinkError> {
        match link.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(State::Missing(self)),
            Err(e) => {
                return Err(SyscallError {
                    call: "stat link pin",
                    io_error: e,
                }
                .into());
            }
            Ok(meta) if !meta.is_file() => return Ok(State::Conflict),
            Ok(_) => {}
        }
        let info = FdLink::from(PinnedLink::from_pin(link)?).info()?;
        Ok(
            if info.link_type().ok() == Some(LinkType::Tracing) && info.program_id() == self.id {
                State::Attached
            } else {
                State::Conflict
            },
        )
    }

    /// Reattach to the verified BTF target and pin the new link. A pin
    /// failure drops the new attachment, leaving any existing pin intact.
    ///
    /// # Errors
    ///
    /// Fails if the target path is invalid, attachment fails or the new link cannot be
    /// pinned.
    pub fn reconnect(self, link: &Path, deadline: Instant) -> Result<(), ProgramError> {
        reconnect(self.fd.as_fd(), link, deadline)
    }
}

fn matches_tracing(info: &bpf_prog_info, written: usize, expected: Expected) -> bool {
    let end = core::mem::offset_of!(bpf_prog_info, attach_btf_id) + size_of::<u32>();
    written >= end
        && info.type_ == bpf_prog_type::BPF_PROG_TYPE_TRACING as u32
        && match expected {
            Expected::Program(id) => id != 0 && info.id == id,
            Expected::Target(id) => id != 0 && info.attach_btf_id == id,
        }
}

fn c_path(path: &Path) -> Result<CString, SyscallError> {
    CString::new(path.as_os_str().as_bytes()).map_err(|e| SyscallError {
        call: "pin path",
        io_error: e.into(),
    })
}

/// Linux descriptors are nonnegative. The BPF ABI stores them in unsigned words.
fn descriptor(fd: BorrowedFd<'_>) -> u32 {
    u32::try_from(fd.as_raw_fd()).expect("live Linux file descriptor")
}

/// The object behind a pin.
fn get(path: &Path) -> Result<OwnedFd, SyscallError> {
    let source = c_path(path)?;

    // SAFETY: bpf_attr is the kernel's plain union. All unused bytes must
    // be zero, including the extension fields of each operation.
    let mut get: bpf_attr = unsafe { std::mem::zeroed() };
    get.__bindgen_anon_4.pathname = source.as_ptr() as u64;

    // SAFETY: source stays live for OBJ_GET, which returns a new FD.
    Ok(unsafe { OwnedFd::from_raw_fd(call(bpf_cmd::BPF_OBJ_GET, &mut get, "bpf_obj_get")?) })
}

fn program_info(fd: BorrowedFd<'_>) -> Result<(bpf_prog_info, usize), SyscallError> {
    // SAFETY: A zeroed record asks for no optional output buffers.
    let mut info = unsafe { std::mem::zeroed::<bpf_prog_info>() };

    // SAFETY: Zeroed integer-only storage is valid even for a different
    // kind of pin. Inspect type and returned length before using a target.
    let written = unsafe { object_info(fd, &mut info)? };
    Ok((info, written as usize))
}

/// Missed return probes on the current link. A missing field, mismatched
/// program, or different link type cannot establish a measured zero.
///
/// # Errors
///
/// Fails if the pin cannot be opened or link information cannot be queried.
pub fn probe_missed(pin: &Path, program: u32) -> Result<Option<u64>, SyscallError> {
    let link = get(pin)?;

    // SAFETY: Zeroed link info has no user pointers or requested lengths.
    let mut info = unsafe { std::mem::zeroed::<bpf_link_info>() };

    // SAFETY: A zeroed BPF info record with no nested buffers.
    let written = unsafe { object_info(link.as_fd(), &mut info)? };
    Ok(return_misses(&info, written as usize, program))
}

fn return_misses(info: &bpf_link_info, written: usize, program: u32) -> Option<u64> {
    if info.type_ != bpf_link_type::BPF_LINK_TYPE_PERF_EVENT as u32 || info.prog_id != program {
        return None;
    }

    // SAFETY: This union member is selected by the perf-event link tag.
    // Zero initialization makes even a short kernel response readable.
    let perf = unsafe { &info.__bindgen_anon_1.perf_event };
    if perf.type_ != bpf_perf_event_type::BPF_PERF_EVENT_KRETPROBE as u32 {
        return None;
    }

    // SAFETY: A return probe selects the kprobe arm.
    let missed = unsafe { &perf.__bindgen_anon_1.kprobe.missed };
    let end = (&raw const *missed).addr() + size_of::<u64>() - (&raw const *info).addr();
    (written >= end).then_some(*missed)
}

/// Read the kernel's record of a BPF object, and return the bytes of it that it wrote.
///
/// # Safety
/// `T` must be zeroed plain storage valid for arbitrary output bytes.
/// No nonzero output pointer or length fields may be supplied.
unsafe fn object_info<T>(fd: BorrowedFd<'_>, info: &mut T) -> Result<u32, SyscallError> {
    // SAFETY: bpf_attr is a plain union whose unused bytes must be zero.
    let mut query = unsafe { std::mem::zeroed::<bpf_attr>() };
    query.info.bpf_fd = descriptor(fd);
    query.info.info_len = u32::try_from(size_of::<T>()).map_err(|_| SyscallError {
        call: "bpf_obj_get_info_by_fd",
        io_error: io::Error::from(io::ErrorKind::InvalidInput),
    })?;
    query.info.info = (&raw mut *info) as u64;

    // SAFETY: the kernel writes at most the advertised size, with exclusive
    // access to info throughout this synchronous call.
    unsafe {
        call(
            bpf_cmd::BPF_OBJ_GET_INFO_BY_FD,
            &mut query,
            "bpf_obj_get_info_by_fd",
        )?;
        Ok(query.info.info_len)
    }
}

fn reconnect(prog: BorrowedFd<'_>, link: &Path, deadline: Instant) -> Result<(), ProgramError> {
    let target = c_path(link)?;
    let attached = retry_busy(deadline, || {
        // SAFETY: zero sets the tracepoint name to NULL for a typed exit.
        let mut open: bpf_attr = unsafe { std::mem::zeroed() };
        open.raw_tracepoint.prog_fd = descriptor(prog);

        // SAFETY: prog remains open. Success returns a new link FD.
        Ok(unsafe {
            OwnedFd::from_raw_fd(call(
                bpf_cmd::BPF_RAW_TRACEPOINT_OPEN,
                &mut open,
                "bpf_raw_tracepoint_open",
            )?)
        })
    })?;

    // SAFETY: zero initializes the kernel union including all flags.
    let mut pin: bpf_attr = unsafe { std::mem::zeroed() };
    pin.__bindgen_anon_4.pathname = target.as_ptr() as u64;
    pin.__bindgen_anon_4.bpf_fd = descriptor(attached.as_fd());

    // SAFETY: target and attached remain valid through OBJ_PIN. On error
    // dropping the only link FD detaches this attempt.
    unsafe { call(bpf_cmd::BPF_OBJ_PIN, &mut pin, "bpf_obj_pin")? };
    Ok(())
}

/// Linux program arrays return a program ID, even though updates take an FD.
///
/// # Safety
/// The descriptor must name a kernel program array with u32 keys and values.
pub(crate) unsafe fn program_id(
    map: &aya::maps::MapFd,
    index: u32,
) -> Result<u32, aya::maps::MapError> {
    let mut id = 0u32;

    // SAFETY: All unused fields of the kernel union must be zero.
    let mut attr: bpf_attr = unsafe { std::mem::zeroed() };
    attr.__bindgen_anon_2.map_fd = descriptor(map.as_fd());
    attr.__bindgen_anon_2.key = (&raw const index) as u64;
    attr.__bindgen_anon_2.__bindgen_anon_1.value = (&raw mut id) as u64;

    // SAFETY: ProgramTable verified the map kind and both sizes. Both
    // pointers stay valid for the entire synchronous lookup.
    match unsafe {
        call(
            bpf_cmd::BPF_MAP_LOOKUP_ELEM,
            &mut attr,
            "bpf_map_lookup_elem",
        )
    } {
        Ok(_) => Ok(id),
        Err(err) if err.io_error.kind() == io::ErrorKind::NotFound => {
            Err(aya::maps::MapError::KeyNotFound)
        }
        Err(err) => Err(err.into()),
    }
}

/// The attributes must match the command and all referenced memory must
/// remain valid through the syscall.
unsafe fn call(cmd: bpf_cmd, attr: &mut bpf_attr, name: &'static str) -> Result<i32, SyscallError> {
    // SAFETY: callers supply the generated kernel layout, with valid
    // buffers for this command.
    let result = unsafe { libc::syscall(libc::SYS_bpf, cmd as u32, attr, size_of::<bpf_attr>()) };
    if result < 0 {
        return Err(SyscallError {
            call: name,
            io_error: io::Error::last_os_error(),
        });
    }
    i32::try_from(result).map_err(|_| SyscallError {
        call: name,
        io_error: io::Error::from(io::ErrorKind::InvalidData),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracing_pins_must_match_kind_and_requested_identity() {
        // SAFETY: The kernel record contains only integer fields.
        let mut p: bpf_prog_info = unsafe { std::mem::zeroed() };
        let size = size_of::<bpf_prog_info>();
        p.id = 41;
        p.attach_btf_id = 19;
        assert!(!matches_tracing(&p, size, Expected::Program(41)));
        p.type_ = bpf_prog_type::BPF_PROG_TYPE_TRACING as u32;
        for expected in [Expected::Program(41), Expected::Target(19)] {
            assert!(matches_tracing(&p, size, expected));
            assert!(!matches_tracing(
                &p,
                core::mem::offset_of!(bpf_prog_info, attach_btf_id),
                expected
            ));
        }
        assert!(!matches_tracing(&p, size, Expected::Program(19)));
        assert!(!matches_tracing(&p, size, Expected::Target(41)));
        p.attach_btf_id = 0;
        assert!(!matches_tracing(&p, size, Expected::Target(0)));
    }

    #[test]
    fn wrong_or_short_link_info_never_counts_as_zero_misses() {
        // SAFETY: All fields, including the nested union, accept zero.
        let mut info: bpf_link_info = unsafe { std::mem::zeroed() };
        let size = size_of::<bpf_link_info>();
        info.prog_id = 43;
        assert_eq!(return_misses(&info, size, 43), None);
        info.type_ = bpf_link_type::BPF_LINK_TYPE_PERF_EVENT as u32;
        assert_eq!(return_misses(&info, size, 43), None);
        info.__bindgen_anon_1.perf_event.type_ =
            bpf_perf_event_type::BPF_PERF_EVENT_KRETPROBE as u32;
        assert_eq!(return_misses(&info, size, 43), Some(0));
        assert_eq!(return_misses(&info, size, 42), None);
        assert_eq!(return_misses(&info, 4, 43), None);
        info.__bindgen_anon_1
            .perf_event
            .__bindgen_anon_1
            .kprobe
            .missed = 5;
        assert_eq!(return_misses(&info, size, 43), Some(5));
    }

    #[test]
    fn rejects_nul_in_a_pin_before_making_a_syscall() {
        let error = c_path(Path::new("valid\0suffix")).unwrap_err();
        assert_eq!(error.io_error.kind(), io::ErrorKind::InvalidInput);
    }
}
