//! Trace program loading and link ownership.
//!
//! [`Hook::load`] performs verification without attaching. That boundary
//! lets callers stage tail-call targets without installing a second hook.
//! [`Hook::install`] does both for one-shot observers.

use aya::programs::kprobe::KProbeLink;
use aya::programs::links::{FdLink, LinkError};
use aya::programs::trace_point::TracePointLink;
use aya::programs::{KProbe, ProbeKind, Program, ProgramError};
use aya::{Btf, Ebpf};
use std::io;
use std::time::{Duration, Instant};

/// Where the program runs. BTF-based variants borrow the loader's kernel
/// type information, which can be shared by all hooks in an object.
#[derive(Clone, Copy)]
pub enum Hook<'a> {
    /// Function entry, resolved by kernel BTF.
    FEntry(&'a str, &'a Btf),

    /// Function return, resolved by kernel BTF.
    FExit(&'a str, &'a Btf),

    /// Typed kernel tracepoint.
    BtfTracePoint(&'a str, &'a Btf),

    /// A tracefs category and event.
    TracePoint {
        /// Tracefs category.
        category: &'a str,

        /// Tracefs event name.
        event: &'a str,
    },

    /// Untyped tracepoint, identified by event name.
    RawTracePoint(&'a str),

    /// Entry probe at the start of a function.
    KProbe(&'a str),

    /// Return probe at a function.
    KRetProbe(&'a str),
}

/// A single owned attachment. Dropping an unpinned link detaches the
/// program. A perf-event attachment may work even when pinning is unavailable.
#[must_use = "dropping the link detaches the program"]
pub enum Link {
    /// A kernel link, ready for pinning.
    Fd(FdLink),

    /// An ordinary tracepoint, potentially backed by a perf event.
    TracePoint(TracePointLink),

    /// A probe, potentially backed by a perf event.
    Probe(KProbeLink),
}

impl Link {
    /// Require a BPF link for pinning or inspection. Unsupported perf-event
    /// links are dropped if conversion fails.
    ///
    /// # Errors
    ///
    /// Fails when the attachment has no file-descriptor-backed BPF link.
    pub fn into_fd(self) -> Result<FdLink, LinkError> {
        match self {
            Self::Fd(link) => Ok(link),
            Self::TracePoint(link) => link.try_into(),
            Self::Probe(link) => link.try_into(),
        }
    }
}

impl Hook<'_> {
    /// Resolve by ELF name, verify and attach. A failed attach unloads
    /// the newly loaded program. Existing loaded programs are untouched.
    ///
    /// # Errors
    ///
    /// Reports a missing program, incompatible hook, load or attach failure. If cleanup
    /// also fails, the unload error takes precedence.
    pub fn install(self, object: &mut Ebpf, name: &str) -> Result<Link, ProgramError> {
        let program = object
            .program_mut(name)
            .ok_or_else(|| ProgramError::InvalidName {
                name: name.to_owned(),
            })?;
        self.load(program)?;
        match self.attach(program) {
            Ok(link) => Ok(link),
            Err(error) => {
                unload(program)?;
                Err(error)
            }
        }
    }

    /// Verify one program. In particular an entry probe cannot be used as
    /// a return probe even though Aya uses the same Rust type for both.
    ///
    /// # Errors
    ///
    /// Reports a mismatched program kind or a load error, including target resolution and
    /// verification failures.
    pub fn load(self, program: &mut Program) -> Result<(), ProgramError> {
        match (self, program) {
            (Self::FEntry(name, btf), Program::FEntry(p)) => p.load(name, btf),
            (Self::FExit(name, btf), Program::FExit(p)) => p.load(name, btf),
            (Self::BtfTracePoint(name, btf), Program::BtfTracePoint(p)) => p.load(name, btf),
            (Self::TracePoint { .. }, Program::TracePoint(p)) => p.load(),
            (Self::RawTracePoint(_), Program::RawTracePoint(p)) => p.load(),
            (Self::KProbe(_), Program::KProbe(p)) if matches!(p.kind(), ProbeKind::Entry) => {
                p.load()
            }
            (Self::KRetProbe(_), Program::KProbe(p)) if matches!(p.kind(), ProbeKind::Return) => {
                p.load()
            }
            _ => Err(ProgramError::UnexpectedProgramType),
        }
    }

    /// Attach an already verified program. For BTF tracing, the kernel
    /// binds the target at load time, so reattachment uses that target.
    ///
    /// # Errors
    ///
    /// Fails if the kind is incompatible, the kernel refuses the attachment or Aya cannot
    /// transfer the link.
    pub fn attach(self, program: &mut Program) -> Result<Link, ProgramError> {
        match (self, program) {
            (Self::FEntry(..), p @ Program::FEntry(_))
            | (Self::FExit(..), p @ Program::FExit(_))
            | (Self::BtfTracePoint(..), p @ Program::BtfTracePoint(_)) => {
                attach_tracing(p, Instant::now()).map(Link::Fd)
            }
            (Self::TracePoint { category, event }, Program::TracePoint(p)) => {
                let id = p.attach(category, event)?;
                p.take_link(id).map(Link::TracePoint)
            }
            (Self::RawTracePoint(name), Program::RawTracePoint(p)) => {
                let id = p.attach(name)?;
                Ok(Link::Fd(p.take_link(id)?.into()))
            }
            (Self::KProbe(name), Program::KProbe(p)) if matches!(p.kind(), ProbeKind::Entry) => {
                attach_probe(p, name)
            }
            (Self::KRetProbe(name), Program::KProbe(p))
                if matches!(p.kind(), ProbeKind::Return) =>
            {
                attach_probe(p, name)
            }
            _ => Err(ProgramError::UnexpectedProgramType),
        }
    }
}

/// Attach a loaded probe, including one reopened from a program pin.
///
/// # Errors
///
/// Fails if the probe cannot be attached or ownership of the link cannot be transferred.
pub fn attach_probe(probe: &mut KProbe, function: &str) -> Result<Link, ProgramError> {
    let id = probe.attach(function, 0)?;
    probe.take_link(id).map(Link::Probe)
}

/// Attach a verified tracing program to its existing target. Pass a shared
/// deadline when replacing a set of links. An expired deadline permits
/// exactly one attempt.
///
/// # Errors
///
/// Rejects non-tracing programs and reports attachment or link errors. A busy target is
/// retried only until the deadline.
pub fn attach_tracing(program: &mut Program, deadline: Instant) -> Result<FdLink, ProgramError> {
    match program {
        Program::FEntry(p) => retry_busy(deadline, || p.attach())
            .and_then(|id| p.take_link(id))
            .map(Into::into),
        Program::FExit(p) => retry_busy(deadline, || p.attach())
            .and_then(|id| p.take_link(id))
            .map(Into::into),
        Program::BtfTracePoint(p) => retry_busy(deadline, || p.attach())
            .and_then(|id| p.take_link(id))
            .map(Into::into),
        _ => Err(ProgramError::UnexpectedProgramType),
    }
}

/// Unload a supported trace program without removing its ELF declaration.
///
/// # Errors
///
/// Rejects unsupported program kinds and propagates errors while unloading the program.
pub fn unload(program: &mut Program) -> Result<(), ProgramError> {
    match program {
        Program::FEntry(p) => p.unload(),
        Program::FExit(p) => p.unload(),
        Program::BtfTracePoint(p) => p.unload(),
        Program::TracePoint(p) => p.unload(),
        Program::RawTracePoint(p) => p.unload(),
        Program::KProbe(p) => p.unload(),
        _ => Err(ProgramError::UnexpectedProgramType),
    }
}

/// The old link can outlive its pin briefly. Only retry that syscall
/// error, sharing one wait budget across the level change.
pub(crate) fn retry_busy<T>(
    deadline: Instant,
    mut attach: impl FnMut() -> Result<T, ProgramError>,
) -> Result<T, ProgramError> {
    let mut delay = Duration::from_millis(1);
    loop {
        match attach() {
            Err(ProgramError::SyscallError(e))
                if e.io_error.kind() == io::ErrorKind::ResourceBusy =>
            {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(ProgramError::SyscallError(e));
                }
                std::thread::sleep(delay.min(left));
                delay = (delay * 2).min(Duration::from_millis(8));
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_retiring_link_can_delay_attachment() {
        let failed = |kind| {
            Err(ProgramError::SyscallError(aya::sys::SyscallError {
                call: "bpf_raw_tracepoint_open",
                io_error: io::Error::from(kind),
            }))
        };
        let busy = io::ErrorKind::ResourceBusy;
        let later = Instant::now() + Duration::from_secs(5);
        let mut transient = [failed(busy), Ok(7)].into_iter();
        assert_eq!(retry_busy(later, || transient.next().unwrap()).unwrap(), 7);
        for (deadline, kind) in [
            (Instant::now(), busy),
            (later, io::ErrorKind::PermissionDenied),
        ] {
            let mut permanent = [failed(kind)].into_iter();
            assert!(matches!(
                retry_busy(deadline, || permanent.next().unwrap()),
                Err(ProgramError::SyscallError(e)) if e.io_error.kind() == kind
            ));
        }
    }
}
