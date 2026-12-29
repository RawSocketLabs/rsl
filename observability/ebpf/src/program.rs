//! Program verification and attachment ownership. Stage tail-call targets
//! with [`Hook::load`], or verify and attach together with [`Hook::install`].

use std::collections::{BTreeMap, btree_map};
use std::fs::File;
use std::num::NonZeroU32;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::{io, iter};

use crate::image::{self, Entry, JumpTable, Map, MapSection, Place, ProgramSection};
use crate::loader::{Object, Resources, Sealed};
use crate::maps::Layout;
use crate::sys::{self, link, types};
use crate::uapi::{LinkType, MapType, ProgramType};

mod device;
pub use device::InfraredLink;
mod hook;
pub use hook::Hook;
use hook::component;
pub(crate) use hook::{Origin, Target};
mod netfilter;
pub use netfilter::{Netfilter, Protocol, Stage};
mod options;
pub use options::{Anchor, AttachOptions, CgroupOrder, Position, Walk};
mod packet;
pub use packet::{PacketRun, UdpFilter, XdpMode};
mod route;
pub use route::{Route, RouteLink};
mod sampling;
mod structure;
pub use sampling::{Access, Branches, Counter, SampleMode, SampleScope, Sampling, Skid};
pub use structure::{Registration, StructOps};
mod traffic;
pub use traffic::{Traffic, TrafficLink};
mod trial;
pub use trial::TestRun;
mod userspace;
mod verifier;
pub use userspace::{Probe, ProbeFile, ProbeScope, Usdt};
pub use verifier::{Detail, Verifier};

/// Kernel refusal with bounded diagnostics. Verifier output can contain
/// program details. Apply application logging policy before forwarding it.
#[derive(Debug, thiserror::Error)]
#[error("{source}{}{log}", if log.is_empty() { "" } else { " " })]
pub struct Rejection {
    /// Original Linux error, even if the diagnostic retry also fails.
    pub source: io::Error,

    /// The last 256 KiB from the verifier, or more after a request for the
    /// [log](Verifier::log). Empty for errors without a log.
    pub log: String,
}

impl From<io::Error> for Rejection {
    fn from(source: io::Error) -> Self {
        Self {
            source,
            log: String::new(),
        }
    }
}

/// Keeps the Linux error itself if there is no log to add.
impl From<Rejection> for io::Error {
    fn from(rejection: Rejection) -> Self {
        if rejection.log.is_empty() {
            rejection.source
        } else {
            Self::new(rejection.source.kind(), rejection)
        }
    }
}

/// Program lifecycle failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ProgramError {
    /// An unknown ELF symbol.
    #[error("no program or structure named {0}")]
    Missing(String),

    /// An incompatible section, hook or BTF target.
    #[error("hook does not match program section or verified target")]
    Mismatch,

    /// The program needs a kernel type, which only a hook can supply.
    #[error("this kind of program can only be loaded with a hook or a structure")]
    Target,

    /// The kernel has no such structure, or a member does not fit.
    #[error("filling in {name}: {source}")]
    Structure {
        /// ELF name of the static.
        name: String,

        /// What does not fit.
        source: image::Error,
    },

    /// A structure that a replacement and its original define in different
    /// sizes, although Linux would accept both. This includes structures of
    /// the kernel that a C program declares only in part.
    #[error("the replaced function has another definition of {0}")]
    Resized(String),

    /// Two structures use one function in different places. Linux verifies a
    /// function for one member of one kind of structure.
    #[error("{0} already serves another kind of structure or another member")]
    Shared(String),

    /// An attachment option that this target does not have.
    #[error("the target does not take this option: {0}")]
    Choice(&'static str),

    /// Loading twice would replace a live descriptor.
    #[error("program is already loaded")]
    Loaded,

    /// The program has no verifier-approved descriptor yet.
    #[error("program is not loaded")]
    Unloaded,

    /// BTF function or tracepoint resolution failed.
    #[error("resolving kernel target: {0}")]
    Btf(#[from] btf::Error),

    /// Linux refused a jump table. Versions before 6.19 do not have them.
    #[error("making a jump table of {name}, known since Linux 6.19: {source}")]
    JumpTable {
        /// ELF program name.
        name: String,

        /// Linux error.
        source: io::Error,
    },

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
pub struct ProgramFd(pub(crate) OwnedFd);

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

    /// Acquire a pinned program.
    ///
    /// # Errors
    ///
    /// Rejects missing pins and descriptors of other objects.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        sys::pinned(path.as_ref(), "prog_type:").map(Self)
    }

    /// Kind of program, or `None` for one newer than this crate.
    ///
    /// # Errors
    ///
    /// Returns kernel or short-information errors.
    pub fn kind(&self) -> io::Result<Option<ProgramType>> {
        let (info, _) = sys::info::<8>(self.as_fd(), 8)?;
        Ok(ProgramType::from_number(info.word(0)))
    }

    /// Another handle to the same program, which can outlive this one.
    ///
    /// # Errors
    ///
    /// Returns the OS error if the descriptor cannot be duplicated.
    pub fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(Self)
    }
}

/// A named linked entry and its optional verified instance.
pub struct Program {
    /// Logical ELF symbol.
    name: String,

    /// Bytecode before FD substitution.
    code: Arc<image::Program>,

    /// The form that a signature covers, with the signature.
    sealed: Option<Sealed>,

    /// Resources kept alive across deferred verification and reloads.
    resources: Arc<Resources>,

    /// How Linux has to check it.
    verifier: Verifier,

    /// What the verifier wrote about the live program.
    log: String,

    /// Live program and exact verification attributes.
    loaded: Option<(ProgramFd, Target)>,
}

impl Program {
    pub(crate) fn new(
        name: &str,
        code: Arc<image::Program>,
        sealed: Option<Sealed>,
        resources: Arc<Resources>,
    ) -> Self {
        Self {
            name: name.into(),
            code,
            sealed,
            resources,
            verifier: Verifier::new(),
            log: String::new(),
            loaded: None,
        }
    }

    /// Program family declared in the object.
    #[must_use]
    pub fn section(&self) -> ProgramSection {
        self.code.entry.section
    }

    /// Program family and the flags declared with it.
    #[must_use]
    pub fn entry(&self) -> Entry {
        self.code.entry
    }

    /// Verify a program that needs no kernel type. This is all that a
    /// program without a link needs, for example one that another program
    /// calls or that [`ProgramFd::test_run`] runs.
    ///
    /// # Errors
    ///
    /// Returns [`ProgramError::Target`] for a kind that names a kernel
    /// type, which [`Hook::load`] or [`Object::struct_ops`] supplies. Rejects double loads and
    /// reports verifier refusals.
    pub fn load(&mut self) -> Result<(), ProgramError> {
        let typed = matches!(
            self.section().place(),
            Place::Function
                | Place::TypedTracePoint
                | Place::SecurityHook
                | Place::CgroupSecurityHook
                | Place::Iterator
                | Place::Extension
                | Place::Callback
        );
        if typed {
            return Err(ProgramError::Target);
        }
        self.verify(Target::new(self.entry()))
    }

    /// Verify an XDP program or a `tc` classifier for the hardware of a network
    /// interface. It can run only there. Attach it with
    /// [`XdpMode::Hardware`] or [`Traffic`], which also shows an example.
    ///
    /// The interface is one of the current network namespace. The program can
    /// use only maps of the same [device](image::Prepared::map_hardware),
    /// which excludes global variables.
    ///
    /// # Errors
    ///
    /// Returns [`ProgramError::Mismatch`] for other kinds of program. Rejects
    /// double loads and reports what Linux or the driver refuses, such as a
    /// network card without this feature.
    pub fn load_on_hardware(&mut self, interface: NonZeroU32) -> Result<(), ProgramError> {
        let mut target = Target::new(self.entry());
        if !matches!(target.kind, ProgramType::Xdp | ProgramType::SchedCls) {
            return Err(ProgramError::Mismatch);
        }
        target.interface = interface.get();
        self.verify(target)
    }

    /// Choose how Linux checks this program from the next load on.
    pub fn verifier(&mut self, settings: Verifier) -> &mut Self {
        self.verifier = settings;
        self
    }

    /// What the verifier wrote about the loaded program. This is empty without
    /// [`Verifier::log`]. The log of a refused program is in
    /// [`ProgramError::Verify`].
    #[must_use]
    pub fn verifier_log(&self) -> &str {
        &self.log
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
        self.log.clear();
    }

    fn verify(&mut self, target: Target) -> Result<(), ProgramError> {
        if self.loaded.is_some() {
            return Err(ProgramError::Loaded);
        }
        let (program, log) = self.instantiate(target)?;
        self.loaded = Some((program, target));
        self.log = log;
        Ok(())
    }

    /// Fill in all descriptors and let Linux verify the result. Also returns
    /// the log, if one was requested.
    fn instantiate(&self, target: Target) -> Result<(ProgramFd, String), ProgramError> {
        let token = self.resources.token.as_ref().map(AsFd::as_fd);
        let descriptor = |name: &str| self.resources.maps[name].as_fd().as_raw_fd();
        if let Some(sealed) = &self.sealed {
            let maps: Vec<_> = sealed.maps.iter().map(|name| descriptor(name)).collect();
            return self.submit(target, &sealed.code, &maps, token);
        }
        let mut bytes = self.code.instructions().to_vec();
        for (index, name) in self.code.map_relocations() {
            let at = index as usize * 8 + 4;
            bytes[at..at + 4].copy_from_slice(&descriptor(name).to_ne_bytes());
        }

        // A table serves one loaded program, which keeps it alive.
        let mut tables = Vec::new();
        for table in self.code.jump_tables() {
            let map = jump_table(table, token).map_err(|source| ProgramError::JumpTable {
                name: self.name.clone(),
                source,
            })?;
            for &site in &table.sites {
                let at = site as usize * 8 + 4;
                bytes[at..at + 4].copy_from_slice(&map.as_raw_fd().to_ne_bytes());
            }
            tables.push(map);
        }

        // The kernel needs descriptors of the modules only during the call.
        let mut owners = BTreeMap::new();
        let variables = self.code.module_variables();
        for &id in self
            .code
            .modules()
            .iter()
            .chain(variables.iter().map(|(_, id)| id))
        {
            if let btree_map::Entry::Vacant(owner) = owners.entry(id) {
                owner.insert(types::by_id(id, token)?);
            }
        }
        let modules = self.code.modules().iter().map(|id| owners[id].as_raw_fd());
        let modules: Vec<_> = iter::once(0).chain(modules).collect();
        for (index, id) in variables {
            let at = *index as usize * 8 + 12;
            bytes[at..at + 4].copy_from_slice(&owners[id].as_raw_fd().to_ne_bytes());
        }
        self.submit(target, &bytes, &modules, token)
    }

    /// Pass the final instructions to Linux. A program without a signature
    /// comes with descriptors of modules, one with a signature with those of
    /// its maps.
    fn submit(
        &self,
        target: Target,
        code: &[u8],
        descriptors: &[RawFd],
        token: Option<BorrowedFd<'_>>,
    ) -> Result<(ProgramFd, String), ProgramError> {
        let load = sys::Load {
            target,
            name: &self.name,
            license: &self.resources.license,
            code,
            types: self.resources.btf.as_deref(),
            functions: self.code.function_info(),
            lines: self.code.line_info(),
            descriptors,
            sealed: self.sealed.as_ref(),
            verifier: self.verifier,
            token,
        };
        let (fd, log) = sys::verify(&load).map_err(|source| ProgramError::Verify {
            name: self.name.clone(),
            source,
        })?;
        Ok((ProgramFd(fd), log))
    }
}

/// Make the map of a table. Linux only takes one that no longer changes.
fn jump_table(table: &JumpTable, token: Option<BorrowedFd<'_>>) -> io::Result<OwnedFd> {
    let layout = Layout {
        kind: MapType::InsnArray.number(),
        key_size: 4,
        value_size: 16,
        max_entries: u32::try_from(table.targets.len()).map_err(io::Error::other)?,
        flags: 0,
    };
    let declaration = Map::new(layout, MapSection::Rodata);
    let map = sys::create("jump_table", &declaration, None, None, None, token)?;
    for (index, target) in (0u32..).zip(&table.targets) {
        let mut value = [0; 16];
        value[..4].copy_from_slice(&target.to_ne_bytes());

        // SAFETY: this map has keys of 4 bytes and values of 16.
        unsafe { sys::update(map.as_fd(), &index.to_ne_bytes(), &value, 0)? };
    }
    sys::freeze(map.as_fd())?;
    Ok(map)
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

    /// Kernel program identity held by this link. It is zero for a structure
    /// of callbacks, whose link holds no single program.
    ///
    /// # Errors
    ///
    /// Returns kernel or short-information errors.
    pub fn program_id(&self) -> io::Result<u32> {
        Ok(sys::info::<16>(self.as_fd(), 12)?.0.word(8))
    }

    /// Kind of attachment, or `None` for one newer than this crate.
    ///
    /// # Errors
    ///
    /// Returns kernel or short-information errors.
    pub fn kind(&self) -> io::Result<Option<LinkType>> {
        let (info, _) = sys::info::<16>(self.as_fd(), 12)?;
        Ok(LinkType::from_number(info.word(0)))
    }

    /// Run another verified program in place of the present one, without
    /// a gap. The kernel offers this for XDP, TCX, netkit, cgroup, network
    /// namespace, socket map and iterator links.
    ///
    /// # Errors
    ///
    /// Rejects an unloaded program. The kernel refuses another kind of
    /// program or a link without replacement.
    pub fn update(&self, program: &Program) -> Result<(), ProgramError> {
        let program = program.fd()?;
        Ok(link::update(self.as_fd(), program.as_fd(), None)?)
    }

    /// As [`update`](Self::update), but only if the link still runs
    /// `expected`. So two processes that update one link cannot undo each
    /// other's work without notice.
    ///
    /// ```no_run
    /// use rsl_ebpf::inspect;
    /// # use rsl_ebpf::program::{Link, Program};
    /// # fn upgrade(link: &Link, next: &Program) -> Result<(), Box<dyn std::error::Error>> {
    /// let present = inspect::program(link.program_id()?)?;
    /// if present.info()?.name == "drop_v1" {
    ///     link.update_from(&present, next)?;
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// As for [`update`](Self::update), and `PermissionDenied` if the link runs
    /// another program.
    pub fn update_from(&self, expected: &ProgramFd, program: &Program) -> Result<(), ProgramError> {
        let program = program.fd()?;
        let expected = Some(expected.as_fd());
        Ok(link::update(self.as_fd(), program.as_fd(), expected)?)
    }

    /// Detach now, although a pin or another descriptor remains. The
    /// kernel offers this for the links that end when their target goes.
    ///
    /// # Errors
    ///
    /// Returns the kernel error, `EOPNOTSUPP` for other links.
    pub fn detach(&self) -> io::Result<()> {
        link::detach(self.as_fd())
    }

    /// Start a walk of an iterator. Each file runs the program over all
    /// objects once, while it is read. The file holds what the program wrote.
    ///
    /// ```no_run
    /// # fn tasks(link: &rsl_ebpf::program::Link) -> std::io::Result<String> {
    /// std::io::read_to_string(link.read()?)
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The kernel refuses links other than [`Hook::Iterator`] made.
    pub fn read(&self) -> io::Result<File> {
        Ok(link::iterate(self.as_fd())?.into())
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
        let target = Target::new(self.direction.into());
        let options = AttachOptions::new();
        Hook::KProbe(function).attach_fd(&self.fd, target, self.direction, &options)
    }
}

/// Attach a loaded entry or return probe using its declared direction.
///
/// # Errors
///
/// Rejects other kinds and returns attachment errors.
pub fn attach_probe(program: &Program, function: &str) -> Result<Link, ProgramError> {
    match program.section() {
        ProgramSection::KProbe | ProgramSection::KRetProbe => {
            Hook::KProbe(function).attach(program)
        }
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
    if target.kind != ProgramType::Tracing {
        return Err(ProgramError::Mismatch);
    }
    Ok(Link(retry_busy(deadline, || {
        link::trace(fd.as_fd(), None, 0)
    })?))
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
}
