//! Read-only program telemetry and identity-checked tracing link recovery.
//!
//! Query program IDs directly while the associated link is held. This
//! avoids enumerating every program on a host and does not keep a link
//! attached after its owner releases it.

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::program::{Link, ProgramFd, retry_busy};
use crate::sys::{self, Buffer, link};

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
        Ok(Self(sys::by_id(link.program_id()?)?))
    }

    /// Sample this program without enumerating other programs.
    ///
    /// # Errors
    ///
    /// Returns the kernel error if program information cannot be read.
    pub fn stats(&self) -> io::Result<Stats> {
        let (info, written) = sys::info::<232>(self.0.as_fd(), 208)?;
        Ok(Stats {
            id: info.word(4),
            runtime: Duration::from_nanos(info.wide(192)),
            runs: info.wide(200),
            recursion_misses: (written >= 216).then(|| info.wide(208)),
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
        let attached = retry_busy(deadline, || link::trace(self.fd.as_fd(), None, 0))?;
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
