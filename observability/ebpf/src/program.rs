//! Program verification and attachment ownership. Stage tail-call targets
//! with [`Hook::load`], or verify and attach together with [`Hook::install`].

use std::ffi::CString;
use std::io;
use std::num::NonZeroU32;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::btf::Btf;
use crate::image::{self, ProgramSection};
use crate::loader::{Object, Resources};
use crate::sys;

mod packet;
pub use packet::{PacketRun, UdpFilter, XdpMode};
mod sampling;
pub use sampling::{Counter, SampleMode, Sampling};
mod userspace;
pub use userspace::{Probe, ProbeFile, Usdt};

/// Kernel refusal with bounded diagnostics. Verifier output can contain
/// program details. Apply application logging policy before forwarding it.
#[derive(Debug, thiserror::Error)]
#[error("{source} {log}")]
pub struct Rejection {
    /// Original Linux error, even if the diagnostic retry also fails.
    pub source: io::Error,

    /// Up to 256 KiB from the verifier. Empty for errors without a log.
    pub log: String,
}

/// Program lifecycle failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ProgramError {
    /// An unknown ELF symbol.
    #[error("no program named {0}")]
    Missing(String),

    /// An incompatible section, hook or BTF target.
    #[error("hook does not match program section or verified target")]
    Mismatch,

    /// Loading twice would replace a live descriptor.
    #[error("program is already loaded")]
    Loaded,

    /// The program has no verifier-approved descriptor yet.
    #[error("program is not loaded")]
    Unloaded,

    /// BTF function or tracepoint resolution failed.
    #[error("resolving kernel target: {0}")]
    Btf(#[from] btf::Error),

    /// The kernel declined the program or its metadata.
    #[error("verifying {name}: {source}")]
    Verify {
        /// ELF program name.
        name: String,

        /// Linux error and verifier diagnostics.
        source: Rejection,
    },

    /// Invalid target name or OS failure.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// A verified kernel program, independent of any attachment.
#[derive(Debug)]
pub struct ProgramFd(OwnedFd);

impl AsFd for ProgramFd {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl ProgramFd {
    /// Keep the program loaded across processes.
    ///
    /// # Errors
    ///
    /// Reports invalid paths and kernel refusal, including an existing pin.
    pub fn pin(&self, path: impl AsRef<Path>) -> io::Result<()> {
        sys::pin(self.as_fd(), path.as_ref())
    }
}

/// A named linked entry and its optional verified instance.
pub struct Program {
    /// Logical ELF symbol.
    name: String,

    /// Bytecode before FD substitution.
    code: Arc<image::Program>,

    /// Resources kept alive across deferred verification and reloads.
    resources: Arc<Resources>,

    /// Live program and exact verification attributes.
    loaded: Option<(ProgramFd, [u32; 3])>,
}

impl Program {
    pub(crate) fn new(name: &str, code: Arc<image::Program>, resources: Arc<Resources>) -> Self {
        Self {
            name: name.into(),
            code,
            resources,
            loaded: None,
        }
    }

    /// Program family declared in the object.
    #[must_use]
    pub fn section(&self) -> ProgramSection {
        self.code.section
    }

    /// Borrow the verified program.
    ///
    /// # Errors
    ///
    /// Returns [`ProgramError::Unloaded`] before verification or after unload.
    pub fn fd(&self) -> Result<&ProgramFd, ProgramError> {
        self.loaded
            .as_ref()
            .map(|(fd, _)| fd)
            .ok_or(ProgramError::Unloaded)
    }

    /// Close the verified descriptor, if any.
    pub(crate) fn release(&mut self) {
        self.loaded = None;
    }

    fn verify(&mut self, target: [u32; 3]) -> Result<(), ProgramError> {
        if self.loaded.is_some() {
            return Err(ProgramError::Loaded);
        }
        let mut bytes = self.code.instructions().to_vec();
        for (index, name) in self.code.map_relocations() {
            let raw = self.resources.maps[name].as_fd().as_raw_fd();
            let at = index as usize * 8 + 4;
            bytes[at..at + 4].copy_from_slice(&raw.to_ne_bytes());
        }
        let load = sys::Load {
            target,
            name: &self.name,
            license: &self.resources.license,
            code: &bytes,
            types: self.resources.btf.as_ref(),
            functions: self.code.function_info(),
        };
        let fd = sys::verify(&load).map_err(|source| ProgramError::Verify {
            name: self.name.clone(),
            source,
        })?;
        self.loaded = Some((ProgramFd(fd), target));
        Ok(())
    }
}

/// File-descriptor-backed kernel attachment. Closing the final reference
/// detaches the program. A bpffs pin also counts as a reference.
#[must_use = "dropping the last link reference detaches the program"]
#[derive(Debug)]
pub struct Link(pub(crate) OwnedFd);

impl AsFd for Link {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl Link {
    /// Keep the attachment through a bpffs pin.
    ///
    /// # Errors
    ///
    /// Returns the path or kernel error. Existing pins are never replaced.
    pub fn pin(&self, path: impl AsRef<Path>) -> io::Result<()> {
        sys::pin(self.as_fd(), path.as_ref())
    }

    /// Acquire an existing attachment.
    ///
    /// # Errors
    ///
    /// Rejects missing pins and non-link descriptors.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        sys::pinned(path.as_ref(), "link_type:").map(Self)
    }

    /// Kernel program identity held by this link.
    ///
    /// # Errors
    ///
    /// Returns kernel or short-information errors.
    pub fn program_id(&self) -> io::Result<u32> {
        Ok(sys::info::<16>(self.as_fd(), 12)?.0.word(8))
    }
}

/// Where a program runs. BTF-based variants borrow the kernel's type
/// information. Multiple hooks can share a single parsed index.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub enum Hook<'a> {
    /// Kernel function entry.
    FEntry(&'a str, &'a Btf<'a>),

    /// Kernel function return.
    FExit(&'a str, &'a Btf<'a>),

    /// Typed kernel tracepoint, without the `btf_trace_` prefix.
    BtfTracePoint(&'a str, &'a Btf<'a>),

    /// A tracefs event.
    TracePoint {
        /// Tracefs category.
        category: &'a str,

        /// Event within the category.
        event: &'a str,
    },

    /// Untyped kernel tracepoint.
    RawTracePoint(&'a str),

    /// Entry probe at the start of a kernel function.
    KProbe(&'a str),

    /// Return probe at a kernel function.
    KRetProbe(&'a str),

    /// Function entry in this application. Sibling threads can also
    /// trigger it. See [`crate::producer::ThreadFilter`].
    UProbe(&'a Probe<'a>),

    /// Function return in this application, with the same scope as [`Self::UProbe`].
    URetProbe(&'a Probe<'a>),

    /// One static event location. Use [`Usdt::install`] for all its sites.
    Usdt(&'a Probe<'a>),

    /// Sample a performance counter on the calling thread across CPUs.
    PerfEvent(Sampling),

    /// Receive packets on an interface in the current network namespace.
    /// The link never replaces another attached XDP program.
    Xdp(NonZeroU32, XdpMode),

    /// Append to the interface's TCX ingress chain.
    TcxIngress(NonZeroU32),

    /// Append to the interface's TCX egress chain.
    TcxEgress(NonZeroU32),

    /// Incoming packets for sockets in a cgroup v2 subtree. Supply the
    /// descriptor of the open cgroup directory.
    CgroupIngress(BorrowedFd<'a>),

    /// Outgoing packets for sockets in a cgroup v2 subtree.
    CgroupEgress(BorrowedFd<'a>),
}

fn component(name: &str) -> io::Result<()> {
    if name.is_empty()
        || matches!(name, "." | "..")
        || name.len() > 255
        || name.contains(['/', '\0'])
    {
        return Err(sys::invalid("invalid tracing target name"));
    }
    Ok(())
}

fn number(path: impl AsRef<Path>) -> io::Result<u32> {
    std::fs::read_to_string(path)?
        .trim()
        .parse()
        .map_err(|_| sys::invalid("invalid event ID"))
}

fn trace_id(category: &str, event: &str) -> io::Result<u32> {
    component(category)?;
    component(event)?;
    let path = |root: &str| {
        Path::new(root)
            .join("events")
            .join(category)
            .join(event)
            .join("id")
    };
    match number(path("/sys/kernel/tracing")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => number(path("/sys/kernel/debug/tracing")),
        result => result,
    }
}

impl Hook<'_> {
    fn target(self, section: ProgramSection) -> Result<[u32; 3], ProgramError> {
        use ProgramSection as S;
        Ok(match (self, section) {
            (Self::FEntry(name, btf), S::FEntry) => [26, 24, btf.function_id(name)?],
            (Self::FExit(name, btf), S::FExit) => [26, 25, btf.function_id(name)?],
            (Self::BtfTracePoint(name, btf), S::BtfTracePoint) => {
                component(name)?;
                [26, 23, btf.typedef_id(&format!("btf_trace_{name}"))?]
            }
            (Self::TracePoint { category, event }, S::TracePoint) => {
                component(category)?;
                component(event)?;
                [5, 0, 0]
            }
            (Self::RawTracePoint(name), S::RawTracePoint) => {
                component(name)?;
                [17, 0, 0]
            }
            (Self::KProbe(name), S::KProbe) | (Self::KRetProbe(name), S::KRetProbe) => {
                component(name)?;
                [2, 0, 0]
            }
            (Self::UProbe(site), S::UProbe) | (Self::URetProbe(site), S::URetProbe)
                if site.note().is_none() =>
            {
                [2, 0, 0]
            }
            (Self::Usdt(site), S::Usdt) if site.note().is_some() => {
                site.check()?;
                [2, 0, 0]
            }
            (Self::PerfEvent(_), S::PerfEvent) => [7, 0, 0],
            (Self::Xdp(..), S::Xdp)
            | (Self::TcxIngress(_), S::TcxIngress)
            | (Self::TcxEgress(_), S::TcxEgress)
            | (Self::CgroupIngress(_), S::CgroupIngress)
            | (Self::CgroupEgress(_), S::CgroupEgress) => packet::target(section)?,
            _ => return Err(ProgramError::Mismatch),
        })
    }

    /// Verify an entry without attaching it. The descriptor can be used
    /// immediately in a [`crate::loader::ProgramTable`].
    ///
    /// # Errors
    ///
    /// Rejects a mismatched hook, a loaded program, or a failed verification.
    pub fn load(self, program: &mut Program) -> Result<(), ProgramError> {
        program.verify(self.target(program.section())?)
    }

    /// Attach a previously verified entry. BTF identities must agree.
    ///
    /// # Errors
    ///
    /// Rejects unloaded programs, incompatible hooks and kernel failures.
    pub fn attach(self, program: &Program) -> Result<Link, ProgramError> {
        let (fd, target) = program.loaded.as_ref().ok_or(ProgramError::Unloaded)?;
        if *target != self.target(program.section())? {
            return Err(ProgramError::Mismatch);
        }
        self.attach_fd(fd)
    }

    /// Verify and attach by ELF name. On attachment failure the newly
    /// verified instance is released. Existing instances remain untouched.
    ///
    /// # Errors
    ///
    /// Reports a missing symbol, verification error or attachment failure.
    pub fn install(self, object: &mut Object, name: &str) -> Result<Link, ProgramError> {
        let program = object
            .program_mut(name)
            .ok_or_else(|| ProgramError::Missing(name.into()))?;
        self.load(program)?;
        let link = self.attach_fd(program.fd()?);
        if link.is_err() {
            program.loaded = None;
        }
        link
    }

    fn attach_fd(self, program: &ProgramFd) -> Result<Link, ProgramError> {
        let fd = program.as_fd();
        let symbol =
            |name: &str| CString::new(name).map_err(|_| sys::invalid("NUL in target name"));
        let link = match self {
            Self::Xdp(index, mode) => sys::packet::interface(fd, index, packet::XDP, mode.flags())?,
            Self::TcxIngress(index) => sys::packet::interface(fd, index, packet::TCX_INGRESS, 0)?,
            Self::TcxEgress(index) => sys::packet::interface(fd, index, packet::TCX_EGRESS, 0)?,
            Self::CgroupIngress(group) => sys::packet::cgroup(fd, group, packet::CGROUP_INGRESS)?,
            Self::CgroupEgress(group) => sys::packet::cgroup(fd, group, packet::CGROUP_EGRESS)?,
            Self::PerfEvent(sampling) => sys::perf(fd, &sys::Event::Sample(sampling))?,
            Self::FEntry(..) | Self::FExit(..) | Self::BtfTracePoint(..) => sys::trace(fd, None)?,
            Self::RawTracePoint(name) => sys::trace(fd, Some(&symbol(name)?))?,
            Self::TracePoint { category, event } => {
                sys::perf(fd, &sys::Event::Tracepoint(trace_id(category, event)?))?
            }
            Self::KProbe(name) | Self::KRetProbe(name) => {
                let pmu = number("/sys/bus/event_source/devices/kprobe/type")?;
                let ret = matches!(self, Self::KRetProbe(_));
                sys::perf(fd, &sys::Event::Kernel(pmu, ret, &symbol(name)?))?
            }
            Self::UProbe(site) | Self::URetProbe(site) | Self::Usdt(site) => {
                site.attach(fd, matches!(self, Self::URetProbe(_)))?
            }
        };
        Ok(Link(link))
    }
}

/// A probe retained across an application restart. Linux uses one program
/// type for both directions, so the caller supplies the trusted direction.
#[derive(Debug)]
pub struct PinnedProbe {
    /// Same owned descriptor used for the identity check.
    fd: ProgramFd,

    /// Entry or return, from the application's persisted contract.
    direction: ProgramSection,
}

impl PinnedProbe {
    /// Open a probe pin and optionally require a known live program ID.
    /// A program with an incompatible type or ID yields `None`.
    ///
    /// # Errors
    ///
    /// Returns pin, kernel query or invalid direction errors.
    pub fn open(
        path: impl AsRef<Path>,
        direction: ProgramSection,
        expected: Option<u32>,
    ) -> io::Result<Option<Self>> {
        if !matches!(
            direction,
            ProgramSection::KProbe | ProgramSection::KRetProbe
        ) {
            return Err(sys::invalid("expected an entry or return probe"));
        }
        let fd = sys::pinned(path.as_ref(), "prog_type:")?;
        let (info, _) = sys::info::<8>(fd.as_fd(), 8)?;
        if info.word(0) != 2 || expected.is_some_and(|id| id == 0 || id != info.word(4)) {
            return Ok(None);
        }
        Ok(Some(Self {
            fd: ProgramFd(fd),
            direction,
        }))
    }

    /// Borrow the checked program for telemetry or tail calls.
    #[must_use]
    pub fn fd(&self) -> &ProgramFd {
        &self.fd
    }

    /// Install the recovered probe on the selected function.
    ///
    /// # Errors
    ///
    /// Rejects invalid names and kernel attachment failures.
    pub fn attach(&self, function: &str) -> Result<Link, ProgramError> {
        component(function)?;
        let hook = if self.direction == ProgramSection::KRetProbe {
            Hook::KRetProbe(function)
        } else {
            Hook::KProbe(function)
        };
        hook.attach_fd(&self.fd)
    }
}

/// Attach a loaded entry or return probe using its declared direction.
///
/// # Errors
///
/// Rejects other kinds and returns attachment errors.
pub fn attach_probe(program: &Program, function: &str) -> Result<Link, ProgramError> {
    match program.section() {
        ProgramSection::KProbe => Hook::KProbe(function).attach(program),
        ProgramSection::KRetProbe => Hook::KRetProbe(function).attach(program),
        _ => Err(ProgramError::Mismatch),
    }
}

/// Retry a retiring tracing link until a shared deadline. An expired
/// deadline still allows one attempt.
///
/// # Errors
///
/// Rejects unloaded or non-tracing programs and returns attachment errors.
pub fn attach_tracing(program: &Program, deadline: Instant) -> Result<Link, ProgramError> {
    let (fd, target) = program.loaded.as_ref().ok_or(ProgramError::Unloaded)?;
    if target[0] != 26 {
        return Err(ProgramError::Mismatch);
    }
    Ok(Link(retry_busy(deadline, || sys::trace(fd.as_fd(), None))?))
}

/// Release this program's verification handle. Links, pins, tail-call
/// tables and observers can keep the kernel program alive.
///
/// # Errors
///
/// Returns [`ProgramError::Unloaded`] if already unloaded.
pub fn unload(program: &mut Program) -> Result<(), ProgramError> {
    program.loaded.take().ok_or(ProgramError::Unloaded)?;
    Ok(())
}

pub(crate) fn retry_busy<T>(
    deadline: Instant,
    mut attach: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let mut delay = Duration::from_millis(1);
    loop {
        match attach() {
            Err(e) if e.kind() == io::ErrorKind::ResourceBusy => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(e);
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
        let busy = io::ErrorKind::ResourceBusy;
        let later = Instant::now() + Duration::from_secs(5);
        let mut transient = [Err(io::Error::from(busy)), Ok(7)].into_iter();
        assert_eq!(retry_busy(later, || transient.next().unwrap()).unwrap(), 7);
        for (deadline, kind) in [
            (Instant::now(), busy),
            (later, io::ErrorKind::PermissionDenied),
        ] {
            let mut permanent = [Err::<(), _>(io::Error::from(kind))].into_iter();
            assert_eq!(
                retry_busy(deadline, || permanent.next().unwrap())
                    .unwrap_err()
                    .kind(),
                kind
            );
        }
    }

    #[test]
    fn names_are_components_and_probes_preserve_direction() {
        for name in ["", ".", "..", "../id", "sched/foo", "a\0b"] {
            assert!(component(name).is_err());
        }
        let hook = Hook::KProbe("function");
        assert!(matches!(
            hook.target(ProgramSection::KRetProbe),
            Err(ProgramError::Mismatch)
        ));
        assert_eq!(hook.target(ProgramSection::KProbe).unwrap(), [2, 0, 0]);
    }
}
