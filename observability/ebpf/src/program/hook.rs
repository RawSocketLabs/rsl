//! Where a program runs. The section of the program says what it is, for
//! example the entry or the return of a function. A hook says where.

use std::ffi::{CString, c_char};
use std::io;
use std::num::NonZeroU32;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;

use super::netfilter::Netfilter;
use super::{AttachOptions, Link, Probe, Program, ProgramError, ProgramFd, Sampling, XdpMode};
use crate::btf::{self, Aggregate, Btf, Parameter};
use crate::image::{Entry, Place, ProgramSection, REGISTERS};
use crate::loader::Object;
use crate::sys::{self, link};
use crate::uapi::{AttachType, ProgramType};

/// Object whose type information holds the target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Origin {
    /// The kernel image.
    Kernel,

    /// A module, by the ID of its BTF object.
    Module(NonZeroU32),

    /// Another BPF program, by its ID.
    Program(u32),
}

/// What the verifier has to know about the target of a program.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Target {
    /// Kind of program.
    pub kind: ProgramType,

    /// Expected attachment type, zero for the kinds without one.
    pub attach: u32,

    /// `BPF_F_*` of the load command.
    pub flags: u32,

    /// Function, typedef or structure in the types of `origin`.
    pub type_id: u32,

    /// Owner of the type.
    pub origin: Origin,

    /// Interface whose driver the program is bound to, or zero.
    pub interface: u32,
}

impl Target {
    /// Properties that come from the declaration alone.
    pub(super) fn new(entry: Entry) -> Self {
        const SLEEPABLE: u32 = 1 << 4;
        const FRAGMENTS: u32 = 1 << 5;
        let section = entry.section;
        Self {
            kind: section.program_type(),
            attach: section.attach_type().map_or(0, AttachType::number),
            flags: if entry.sleepable { SLEEPABLE } else { 0 }
                | if entry.fragments { FRAGMENTS } else { 0 },
            type_id: 0,
            origin: Origin::Kernel,
            interface: 0,
        }
    }
}

/// Where a program runs. The program's section decides between entry and
/// return or between directions, so one variant serves both. Variants that
/// use BTF borrow the type information of the kernel or of a module, which
/// several hooks can share.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub enum Hook<'a> {
    /// A kernel function, for `fentry`, `fexit`, `fmod_ret` and `fsession`.
    Function(&'a str, &'a Btf<'a>),

    /// Several kernel functions with one link, for the `.multi` forms.
    Functions(&'a [&'a str], &'a Btf<'a>),

    /// A function of another loaded BPF program. It is observed by a
    /// function program and replaced by an `freplace` program, for as long as
    /// the link is open.
    BpfFunction {
        /// Name in the other program. Replacement needs a global function.
        function: &'a str,

        /// The other program.
        program: &'a ProgramFd,
    },

    /// Typed kernel tracepoint, without the `btf_trace_` prefix.
    BtfTracePoint(&'a str, &'a Btf<'a>),

    /// A security hook for the whole system, such as `file_open`.
    Lsm(&'a str, &'a Btf<'a>),

    /// A security hook for the members of a cgroup v2 directory.
    LsmCgroup(&'a str, &'a Btf<'a>, BorrowedFd<'a>),

    /// Kernel objects such as `task` or `bpf_map`, read with [`Link::read`].
    /// Choose some of them with [`AttachOptions::walk`].
    Iterator(&'a str, &'a Btf<'a>),

    /// A tracefs event.
    TracePoint {
        /// Tracefs category.
        category: &'a str,

        /// Event within the category.
        event: &'a str,
    },

    /// Untyped kernel tracepoint.
    RawTracePoint(&'a str),

    /// The start or the return of a kernel function.
    KProbe(&'a str),

    /// An instruction inside a kernel function, by its byte offset.
    KProbeAt(&'a str, u64),

    /// Several kernel functions with one link.
    KProbes(&'a [&'a str]),

    /// [`Self::KProbes`] by the addresses of the functions, as
    /// `/proc/kallsyms` lists them. This finds a function whose name another
    /// one has too, and Linux need not search for names.
    KProbeAddresses(&'a [u64]),

    /// The start or the return of a function in an application. The
    /// [`Probe`] says which processes it covers.
    UProbe(&'a Probe<'a>),

    /// Several addresses in one application file with one link.
    UProbes(&'a [Probe<'a>]),

    /// One static event location. Use [`super::Usdt::install`] for all its sites.
    Usdt(&'a Probe<'a>),

    /// Samples of a performance counter.
    PerfEvent(Sampling),

    /// Receive packets on an interface in the current network namespace.
    /// The link never replaces another attached XDP program.
    Xdp(NonZeroU32, XdpMode),

    /// The TCX chain of an interface. New programs go last unless
    /// [`AttachOptions::position`] says otherwise.
    Tcx(NonZeroU32),

    /// A netkit device, always named by its primary interface.
    Netkit(NonZeroU32),

    /// Members of a cgroup v2 subtree. Supply the descriptor of the open
    /// cgroup directory.
    Cgroup(BorrowedFd<'a>),

    /// A network namespace, such as an open `/proc/self/ns/net`.
    Namespace(BorrowedFd<'a>),

    /// The sockets in a socket map or socket hash. Attach first and add the
    /// sockets then: each one keeps the programs that the map has when it
    /// enters, until it leaves the map.
    SocketMap(BorrowedFd<'a>),

    /// A netfilter hook in the current network namespace.
    Netfilter(Netfilter),
}

pub(super) fn component(name: &str) -> io::Result<()> {
    if name.is_empty()
        || matches!(name, "." | "..")
        || name.len() > 255
        || name.contains(['/', '\0'])
    {
        return Err(sys::invalid("invalid tracing target name"));
    }
    Ok(())
}

pub(super) fn number(path: impl AsRef<Path>) -> io::Result<u32> {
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

fn symbol(name: &str) -> io::Result<CString> {
    component(name)?;
    CString::new(name).map_err(|_| sys::invalid("NUL in target name"))
}

/// Module that this type information belongs to, or the kernel.
pub(super) fn origin(btf: &Btf<'_>) -> io::Result<Origin> {
    match btf.object_id() {
        Some(id) => Ok(Origin::Module(id)),
        None if btf.base().is_none() => Ok(Origin::Kernel),
        None => Err(sys::invalid(
            "module types without their kernel ID: get them from ModuleTypes",
        )),
    }
}

/// ID of a program and its type information.
fn types_of(program: &ProgramFd) -> Result<(u32, Vec<u8>), ProgramError> {
    let (info, _) = sys::info::<132>(program.as_fd(), 132)?;
    let types = NonZeroU32::new(info.word(128))
        .ok_or_else(|| sys::invalid("the target program has no type information"))?;
    let bytes = sys::types::read(sys::types::by_id(types, None)?.as_fd())?;
    Ok((info.word(4), bytes))
}

/// ID of a program and type ID of one of its functions.
fn function_in(program: &ProgramFd, name: &str) -> Result<(u32, u32), ProgramError> {
    let (id, bytes) = types_of(program)?;
    Ok((id, Btf::parse(&bytes)?.function_id(name)?))
}

/// Name of the context that Linux recognizes in a function of such a program.
/// To every other kind of program the same structure is ordinary memory.
fn context_name(kind: ProgramType) -> Option<&'static str> {
    use ProgramType as P;
    Some(match kind {
        P::SocketFilter
        | P::SchedCls
        | P::SchedAct
        | P::CgroupSkb
        | P::LwtIn
        | P::LwtOut
        | P::LwtXmit
        | P::LwtSeg6local
        | P::SkSkb
        | P::FlowDissector => "__sk_buff",
        P::Xdp => "xdp_md",
        P::KProbe => REGISTERS,
        P::PerfEvent => "bpf_perf_event_data",
        P::RawTracePoint | P::RawTracePointWritable => "bpf_raw_tracepoint_args",
        P::CgroupSock => "bpf_sock",
        P::CgroupSockAddr => "bpf_sock_addr",
        P::CgroupSockOpt => "bpf_sockopt",
        P::CgroupSysctl => "bpf_sysctl",
        P::CgroupDevice => "bpf_cgroup_dev_ctx",
        P::SockOps => "bpf_sock_ops",
        P::SkMsg => "sk_msg_md",
        P::SkReusePort => "sk_reuseport_md",
        P::SkLookup => "bpf_sk_lookup",
        P::Netfilter => "bpf_nf_ctx",
        P::TracePoint | P::LircMode2 | P::Tracing | P::StructOps | P::Ext | P::Lsm | P::Syscall => {
            return None;
        }
    })
}

/// The structure behind each parameter that is a pointer to one.
fn structures<'a>(btf: &'a Btf<'_>, name: &str) -> Result<Vec<Option<Aggregate<'a>>>, btf::Error> {
    let id = btf.function_id(name)?;
    let signature = btf
        .definition_by_id(id)?
        .signature()
        .ok_or(btf::Error::InvalidRecord(id))?;
    let structure = |parameter: Parameter| {
        let ty = btf.definition_by_id(parameter.type_id).ok()?.ty().ok()?;
        ty.pointee().ok()?.aggregate()
    };
    Ok(signature.parameters().map(structure).collect())
}

/// Find a structure that the replacement would read past its end. Linux
/// checks the memory for the original's definition and compares only names.
/// The length of a `context` has no meaning.
fn resized(
    ours: &Btf<'_>,
    function: &str,
    theirs: &Btf<'_>,
    original: &str,
    context: Option<&str>,
) -> Result<Option<String>, btf::Error> {
    let (ours, theirs) = (structures(ours, function)?, structures(theirs, original)?);
    Ok(ours
        .into_iter()
        .zip(theirs)
        .filter_map(|(ours, theirs)| ours.zip(theirs))
        .find(|(ours, theirs)| {
            ours.size_bytes() != theirs.size_bytes()
                && context.is_none_or(|name| name.as_bytes() != ours.name())
        })
        .map(|(ours, _)| String::from_utf8_lossy(ours.name()).into_owned()))
}

impl Hook<'_> {
    /// Does this hook belong to the kind of program in `section`?
    fn suits(&self, section: ProgramSection) -> bool {
        let place = section.place();
        match self {
            Self::Function(..) => place == Place::Function,
            Self::Functions(..) => place == Place::Functions,
            Self::BpfFunction { .. } => matches!(place, Place::Function | Place::Extension),
            Self::BtfTracePoint(..) => place == Place::TypedTracePoint,
            Self::Lsm(..) => place == Place::SecurityHook,
            Self::LsmCgroup(..) => place == Place::CgroupSecurityHook,
            Self::Iterator(..) => place == Place::Iterator,
            Self::TracePoint { .. } => place == Place::TracePoint,
            Self::RawTracePoint(_) => place == Place::RawTracePoint,
            Self::KProbe(_) => place == Place::KernelProbe,

            // The kernel can only return from the start of a function.
            Self::KProbeAt(..) => section == ProgramSection::KProbe,
            Self::KProbes(_) | Self::KProbeAddresses(_) => place == Place::KernelProbes,
            Self::UProbe(site) => place == Place::UserProbe && site.note().is_none(),
            Self::UProbes(_) => place == Place::UserProbes,
            Self::Usdt(site) => place == Place::StaticEvent && site.note().is_some(),
            Self::PerfEvent(_) => place == Place::Counter,
            Self::Xdp(..) => place == Place::Receive,
            Self::Tcx(_) => place == Place::TrafficControl,
            Self::Netkit(_) => place == Place::Netkit,
            Self::Cgroup(_) => place == Place::Cgroup,
            Self::Namespace(_) => place == Place::Namespace,
            Self::SocketMap(_) => place == Place::SocketMap,
            Self::Netfilter(_) => place == Place::Netfilter,
        }
    }

    /// Check the hook against the declaration and find its types.
    pub(super) fn target(self, entry: Entry) -> Result<Target, ProgramError> {
        if !self.suits(entry.section) {
            return Err(ProgramError::Mismatch);
        }
        let mut target = Target::new(entry);
        match self {
            Self::Function(name, btf) => {
                target.type_id = btf.function_id(name)?;
                target.origin = origin(btf)?;
            }
            Self::BpfFunction { function, program } => {
                let (id, type_id) = function_in(program, function)?;
                target.type_id = type_id;
                target.origin = Origin::Program(id);
            }
            Self::BtfTracePoint(name, btf) => {
                component(name)?;
                target.type_id = btf.typedef_id(&format!("btf_trace_{name}"))?;
                target.origin = origin(btf)?;
            }
            Self::Lsm(name, btf) | Self::LsmCgroup(name, btf, _) => {
                component(name)?;
                target.type_id = btf.function_id(&format!("bpf_lsm_{name}"))?;
            }
            Self::Iterator(name, btf) => {
                component(name)?;
                target.type_id = btf.function_id(&format!("bpf_iter_{name}"))?;
                target.origin = origin(btf)?;
            }
            Self::TracePoint { category, event } => {
                component(category)?;
                component(event)?;
            }
            Self::RawTracePoint(name) | Self::KProbe(name) | Self::KProbeAt(name, _) => {
                component(name)?;
            }
            Self::Usdt(site) => site.check()?,
            Self::UProbes(sites) => {
                sites.iter().try_for_each(Probe::check)?;
            }
            Self::Functions(_, btf) => target.origin = origin(btf)?,
            Self::Xdp(index, mode) => {
                let (flags, interface) = mode.binding(index);
                target.flags |= flags;
                target.interface = interface;
            }
            Self::KProbes(_)
            | Self::KProbeAddresses(_)
            | Self::UProbe(_)
            | Self::PerfEvent(_)
            | Self::Tcx(_)
            | Self::Netkit(_)
            | Self::Cgroup(_)
            | Self::Namespace(_)
            | Self::SocketMap(_)
            | Self::Netfilter(_) => {}
        }
        Ok(target)
    }

    /// Verify an entry without attaching it. The descriptor can be used
    /// immediately in a [`crate::loader::ProgramTable`]. A kind that needs
    /// no kernel type can also use [`Program::load`].
    ///
    /// # Errors
    ///
    /// Rejects a mismatched hook, a loaded program, or a failed verification.
    pub fn load(self, program: &mut Program) -> Result<(), ProgramError> {
        self.compare(program)?;
        program.verify(self.target(program.entry())?)
    }

    /// Check a replacement for what Linux does not compare.
    fn compare(self, replacement: &Program) -> Result<(), ProgramError> {
        let Self::BpfFunction { function, program } = self else {
            return Ok(());
        };
        let Some(ours) = replacement.resources.btf.as_deref() else {
            return Ok(());
        };
        if replacement.section().place() != Place::Extension {
            return Ok(());
        }
        let ours = sys::types::read(ours.as_fd())?;
        let (_, theirs) = types_of(program)?;
        match resized(
            &Btf::parse(&ours)?,
            &replacement.name,
            &Btf::parse(&theirs)?,
            function,
            program.kind()?.and_then(context_name),
        )? {
            Some(structure) => Err(ProgramError::Resized(structure)),
            None => Ok(()),
        }
    }

    /// Attach a previously verified entry. BTF identities must agree.
    ///
    /// # Errors
    ///
    /// Rejects unloaded programs, incompatible hooks and kernel failures.
    pub fn attach(self, program: &Program) -> Result<Link, ProgramError> {
        self.attach_with(program, &AttachOptions::new())
    }

    /// Attach a previously verified entry with a cookie, a position in a
    /// chain or another choice.
    ///
    /// # Errors
    ///
    /// Rejects what [`Self::attach`] rejects and a choice that this target
    /// does not have.
    pub fn attach_with(
        self,
        program: &Program,
        options: &AttachOptions<'_>,
    ) -> Result<Link, ProgramError> {
        let (fd, verified) = program.loaded.as_ref().ok_or(ProgramError::Unloaded)?;
        let entry = program.entry();
        let target = self.target(entry)?;

        // A replacement can move to another program with an equal prototype.
        if *verified != target && entry.section.place() != Place::Extension {
            return Err(ProgramError::Mismatch);
        }
        if *verified != target {
            self.compare(program)?;
        }
        self.attach_fd(fd, target, entry.section, options)
    }

    /// Verify and attach by ELF name. On attachment failure the newly
    /// verified instance is released. Existing instances remain untouched.
    ///
    /// # Errors
    ///
    /// Reports a missing symbol, verification error or attachment failure.
    pub fn install(self, object: &mut Object, name: &str) -> Result<Link, ProgramError> {
        self.install_with(object, name, &AttachOptions::new())
    }

    /// Verify and attach by ELF name, with the choices of [`Self::attach_with`].
    ///
    /// # Errors
    ///
    /// Reports the errors of [`Self::install`] and [`Self::attach_with`].
    pub fn install_with(
        self,
        object: &mut Object,
        name: &str,
        options: &AttachOptions<'_>,
    ) -> Result<Link, ProgramError> {
        let program = object
            .program_mut(name)
            .ok_or_else(|| ProgramError::Missing(name.into()))?;
        self.load(program)?;
        let link = self.attach_with(program, options);
        if link.is_err() {
            program.release();
        }
        link
    }

    pub(super) fn attach_fd(
        self,
        program: &ProgramFd,
        target: Target,
        section: ProgramSection,
        options: &AttachOptions<'_>,
    ) -> Result<Link, ProgramError> {
        options.check(section.place())?;
        let fd = program.as_fd();
        let attach = section.attach_type();
        let link = match self {
            Self::Function(..) | Self::BtfTracePoint(..) | Self::Lsm(..) => {
                typed(fd, attach, options.cookie)?
            }
            Self::BpfFunction { program, .. } if section.place() == Place::Extension => {
                let details = link::Details::Tracing {
                    function: target.type_id,
                    cookie: options.cookie,
                };

                // Extensions have no attachment type. The kernel expects zero.
                let none = AttachType::CgroupInetIngress;
                link::create(
                    fd,
                    link::Target::Descriptor(program.as_fd()),
                    none,
                    0,
                    details,
                )?
            }
            Self::BpfFunction { .. } => typed(fd, attach, options.cookie)?,
            Self::Functions(names, btf) => functions(fd, attach, names, btf, options.cookies)?,
            Self::Iterator(name, _) => {
                if options.walk.is_some_and(|walk| !walk.suits(name)) {
                    return Err(ProgramError::Choice("walk"));
                }
                let walk = options.walk.map(super::Walk::encode);
                let details = walk
                    .as_ref()
                    .map_or(link::Details::None, link::Details::Iterator);
                create(fd, link::Target::Program, attach, 0, details)?
            }
            Self::TracePoint { category, event } => {
                let event = sys::Event::Tracepoint(trace_id(category, event)?);
                sys::perf(fd, &event, options.cookie)?
            }
            Self::RawTracePoint(name) => link::trace(fd, Some(&symbol(name)?), options.cookie)?,
            Self::KProbe(name) => kernel_probe(fd, name, 0, section, options.cookie)?,
            Self::KProbeAt(name, offset) => {
                kernel_probe(fd, name, offset, section, options.cookie)?
            }
            Self::KProbes(names) => kernel_probes(fd, names, section, options.cookies)?,
            Self::KProbeAddresses(addresses) => {
                let functions = link::Functions::Addresses(addresses);
                attach_probes(fd, functions, section, options.cookies)?
            }
            Self::UProbe(site) => site.attach(fd, section.returns(), options.cookie)?,
            Self::Usdt(site) => site.attach(fd, false, site.cookie())?,
            Self::UProbes(sites) => Probe::attach_all(sites, fd, section, options.cookies)?,
            Self::PerfEvent(sampling) => {
                sys::perf(fd, &sys::Event::Sample(sampling), options.cookie)?
            }
            Self::Xdp(index, mode) => {
                let target = link::Target::Interface(index);
                create(fd, target, attach, mode.flags(), link::Details::None)?
            }
            Self::Tcx(index) | Self::Netkit(index) => {
                chain(fd, link::Target::Interface(index), attach, options)?
            }
            Self::Cgroup(group) | Self::LsmCgroup(_, _, group) => {
                chain(fd, link::Target::Descriptor(group), attach, options)?
            }
            Self::Namespace(target) | Self::SocketMap(target) => {
                let target = link::Target::Descriptor(target);
                create(fd, target, attach, 0, link::Details::None)?
            }
            Self::Netfilter(place) => {
                create(fd, link::Target::Program, attach, 0, place.details())?
            }
        };
        Ok(Link(link))
    }
}

/// `link::create` for the sections with an attachment type.
fn create(
    fd: BorrowedFd<'_>,
    target: link::Target<'_>,
    attach: Option<AttachType>,
    flags: u32,
    details: link::Details<'_>,
) -> Result<OwnedFd, ProgramError> {
    let attach = attach.ok_or(ProgramError::Mismatch)?;
    Ok(link::create(fd, target, attach, flags, details)?)
}

/// Attach to the target that the program was verified for. Only the newer
/// command takes a cookie, so use the older one without.
fn typed(
    fd: BorrowedFd<'_>,
    attach: Option<AttachType>,
    cookie: u64,
) -> Result<OwnedFd, ProgramError> {
    if cookie == 0 {
        return Ok(link::trace(fd, None, 0)?);
    }
    let details = link::Details::Tracing {
        function: 0,
        cookie,
    };
    create(fd, link::Target::Program, attach, 0, details)
}

/// Attach at a place in an ordered chain.
pub(super) fn chain(
    fd: BorrowedFd<'_>,
    target: link::Target<'_>,
    attach: Option<AttachType>,
    options: &AttachOptions<'_>,
) -> Result<OwnedFd, ProgramError> {
    let (flags, neighbour, revision) = options.chain();
    let details = link::Details::Chain {
        neighbour,
        revision,
    };
    create(fd, target, attach, flags, details)
}

fn functions(
    fd: BorrowedFd<'_>,
    attach: Option<AttachType>,
    names: &[&str],
    btf: &Btf<'_>,
    cookies: &[u64],
) -> Result<OwnedFd, ProgramError> {
    let ids = names
        .iter()
        .map(|name| btf.function_id(name))
        .collect::<Result<Vec<_>, _>>()?;
    let details = link::Details::Functions { ids: &ids, cookies };
    create(fd, link::Target::Program, attach, 0, details)
}

fn kernel_probe(
    fd: BorrowedFd<'_>,
    name: &str,
    offset: u64,
    section: ProgramSection,
    cookie: u64,
) -> io::Result<OwnedFd> {
    let event = sys::Event::Kernel {
        pmu: number("/sys/bus/event_source/devices/kprobe/type")?,
        returns: section.returns(),
        symbol: &symbol(name)?,
        offset,
    };
    sys::perf(fd, &event, cookie)
}

fn kernel_probes(
    fd: BorrowedFd<'_>,
    names: &[&str],
    section: ProgramSection,
    cookies: &[u64],
) -> Result<OwnedFd, ProgramError> {
    let names = names
        .iter()
        .map(|name| symbol(name))
        .collect::<io::Result<Vec<_>>>()?;
    let pointers: Vec<*const c_char> = names.iter().map(|name| name.as_ptr()).collect();
    attach_probes(fd, link::Functions::Names(&pointers), section, cookies)
}

/// Attach to several kernel functions with one link.
fn attach_probes(
    fd: BorrowedFd<'_>,
    functions: link::Functions<'_>,
    section: ProgramSection,
    cookies: &[u64],
) -> Result<OwnedFd, ProgramError> {
    let details = link::Details::KernelFunctions {
        flags: u32::from(section.returns()),
        functions,
        cookies,
    };
    create(fd, link::Target::Program, section.attach_type(), 0, details)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(hook: Hook<'_>, section: ProgramSection) -> Result<(u32, u32), ProgramError> {
        hook.target(section.into())
            .map(|t| (t.kind.number(), t.attach))
    }

    /// Type information with a function `f` that takes a number and a
    /// pointer to a structure of this name and size.
    fn function(structure: &str, size: u32) -> Vec<u8> {
        let names = format!("\0f\0{structure}\0");
        let records = [
            &[1, 1 << 24, 4, 32][..],
            &[3, 4 << 24, size],
            &[0, 2 << 24, 2],
            &[0, 13 << 24 | 2, 1, 1, 1, 1, 3],
            &[1, 12 << 24 | 1, 4],
        ]
        .concat();
        let records: Vec<u8> = records.iter().flat_map(|n| n.to_ne_bytes()).collect();
        let mut bytes = [0xeb9fu16.to_ne_bytes(), [1, 0]].concat();
        for size in [24, 0, records.len(), records.len(), names.len()] {
            bytes.extend(u32::try_from(size).unwrap().to_ne_bytes());
        }
        [bytes, records, names.into_bytes()].concat()
    }

    #[test]
    fn a_replacement_agrees_on_the_size_of_each_structure() {
        let compare = |ours: &[u8], theirs: &[u8]| {
            let (ours, theirs) = (Btf::parse(ours).unwrap(), Btf::parse(theirs).unwrap());
            let context = context_name(ProgramType::Xdp);
            resized(&ours, "f", &theirs, "f", context).unwrap()
        };
        let visit = function("Visit", 8);
        assert_eq!(compare(&visit, &visit), None);
        for size in [4, 16] {
            let other = function("Visit", size);
            assert_eq!(compare(&other, &visit).as_deref(), Some("Visit"));
        }

        // This crate declares contexts without their fields.
        let context = function("xdp_md", 0);
        assert_eq!(compare(&context, &function("xdp_md", 24)), None);

        // The context of another kind of program is memory like any other.
        let (ours, theirs) = (function("bpf_sock", 80), function("bpf_sock", 8));
        assert_eq!(compare(&ours, &theirs).as_deref(), Some("bpf_sock"));

        let types = Btf::parse(&visit).unwrap();
        assert!(resized(&types, "g", &types, "f", None).is_err());
    }

    /// Linux checks the memory behind a structure that it does not know as the
    /// context, so another processor's name for the registers is no excuse.
    #[test]
    fn only_registers_of_this_processor_have_no_size() {
        let compare = |name| {
            let (ours, theirs) = (function(name, 8), function(name, 4));
            let (ours, theirs) = (Btf::parse(&ours).unwrap(), Btf::parse(&theirs).unwrap());
            resized(&ours, "f", &theirs, "f", context_name(ProgramType::KProbe)).unwrap()
        };
        for name in ["pt_regs", "user_pt_regs", "user_regs_struct"] {
            let refused = (name != REGISTERS).then(|| name.to_owned());
            assert_eq!(compare(name), refused);
        }
    }

    #[test]
    fn names_are_components_of_a_path() {
        for name in ["", ".", "..", "../id", "sched/foo", "a\0b"] {
            assert!(component(name).is_err());
        }
    }

    #[test]
    fn the_section_decides_the_direction_and_the_hook_only_the_place() {
        use ProgramSection as S;
        let index = NonZeroU32::MIN;
        let dir = std::fs::File::open(".").unwrap();
        for (hook, section, expected) in [
            (Hook::KProbe("f"), S::KProbe, (2, 0)),
            (Hook::KProbe("f"), S::KRetProbe, (2, 0)),
            (Hook::KProbeAt("f", 4), S::KProbe, (2, 0)),
            (Hook::KProbes(&["f"]), S::KProbeMulti, (2, 42)),
            (Hook::KProbes(&["f"]), S::KProbeSession, (2, 56)),
            (Hook::KProbeAddresses(&[4096]), S::KRetProbeMulti, (2, 42)),
            (Hook::Xdp(index, XdpMode::Generic), S::Xdp, (6, 37)),
            (Hook::Tcx(index), S::TcxIngress, (3, 46)),
            (Hook::Tcx(index), S::TcxEgress, (3, 47)),
            (Hook::Netkit(index), S::NetkitPeer, (3, 55)),
            (Hook::Cgroup(dir.as_fd()), S::CgroupIngress, (8, 0)),
            (Hook::Cgroup(dir.as_fd()), S::CgroupEgress, (8, 1)),
            (Hook::Cgroup(dir.as_fd()), S::Bind4, (18, 8)),
            (Hook::Namespace(dir.as_fd()), S::SocketLookup, (30, 36)),
        ] {
            assert_eq!(target(hook, section).unwrap(), expected, "{section:?}");
            assert!(target(hook, S::SocketFilter).is_err());
            assert!(target(hook, S::TracePoint).is_err());
        }
        assert!(target(Hook::KProbeAt("f", 4), S::KRetProbe).is_err());
        assert!(target(Hook::Tcx(index), S::NetkitPeer).is_err());
    }

    #[test]
    fn module_types_need_the_identity_of_their_object() {
        // A header, one pointer to `void` and the empty string.
        let bytes: Vec<u8> = [0xeb9f, 1]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .chain(
                [24u32, 0, 12, 12, 1, 0, 2 << 24, 0]
                    .into_iter()
                    .flat_map(u32::to_le_bytes),
            )
            .chain([0])
            .collect();
        let kernel = Btf::parse(&bytes).unwrap();
        assert_eq!(origin(&kernel).unwrap(), Origin::Kernel);
        let module = Btf::parse_split(&bytes, &kernel).unwrap();
        assert!(origin(&module).is_err());
        let id = NonZeroU32::new(7).unwrap();
        let module = module.with_object_id(id);
        let hook = Hook::Functions(&["f"], &module);
        let target = hook.target(ProgramSection::FEntryMulti.into()).unwrap();
        assert_eq!(target.origin, Origin::Module(id));
    }

    #[test]
    fn declared_properties_and_the_xdp_mode_reach_the_load_flags() {
        let index = NonZeroU32::new(7).unwrap();
        let mut entry = Entry::from(ProgramSection::Xdp);
        entry.fragments = true;
        let bound = Hook::Xdp(index, XdpMode::DriverBound)
            .target(entry)
            .unwrap();
        assert_eq!((bound.flags, bound.interface), (1 << 5 | 1 << 6, 7));
        let shared = Hook::Xdp(index, XdpMode::Driver).target(entry).unwrap();
        assert_eq!((shared.flags, shared.interface), (1 << 5, 0));
        let entry = Entry::from(ProgramSection::Syscall);
        assert_eq!(Target::new(entry).flags, 1 << 4);
    }
}
