//! Program kinds an object can declare. Each row of the table says how a
//! kind is spelled in the ELF file, what the kernel calls it and which sort
//! of place it attaches to. Parsing, loading and generated code read it.

use crate::uapi::{AttachType, ProgramType};

/// The sort of place a program attaches to. A program without a link has
/// its own method, named here.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum Place {
    /// One kernel function, found through type information.
    Function,

    /// Several kernel functions, found through type information.
    Functions,

    /// A kernel tracepoint with typed arguments.
    TypedTracePoint,

    /// A security hook, system-wide.
    SecurityHook,

    /// A security hook, for the members of one cgroup.
    CgroupSecurityHook,

    /// Kernel objects that a process reads as a file.
    Iterator,

    /// A function of another loaded BPF program.
    Extension,

    /// A tracefs event.
    TracePoint,

    /// A kernel tracepoint with untyped arguments.
    RawTracePoint,

    /// One address in the kernel.
    KernelProbe,

    /// Several kernel functions, found by name.
    KernelProbes,

    /// One address in an application.
    UserProbe,

    /// Several addresses in one application.
    UserProbes,

    /// A static event of an application.
    StaticEvent,

    /// A performance counter.
    Counter,

    /// The receive path of a network interface.
    Receive,

    /// The TCX chain of a network interface.
    TrafficControl,

    /// A netkit device.
    Netkit,

    /// A cgroup v2 directory.
    Cgroup,

    /// A network namespace.
    Namespace,

    /// A map of sockets.
    SocketMap,

    /// A netfilter hook.
    Netfilter,

    /// A socket option of one socket.
    Socket,

    /// An infrared receiver device.
    Infrared,

    /// An entry of a device or CPU map.
    MapEntry,

    /// A structure of kernel callbacks.
    Callback,

    /// Traffic control or a route, both of which are configured over netlink.
    Netlink,

    /// Nothing. A process or another program runs it.
    Direct,
}

/// One row of the table.
struct Row {
    /// Accepted ELF spellings, preferred one first.
    names: &'static [&'static str],

    /// Type given to the kernel.
    program: ProgramType,

    /// Attachment type, for the program types that have several.
    attach: Option<AttachType>,

    /// Sort of place.
    place: Place,
}

macro_rules! sections {
    ($(
        $(#[doc = $doc:literal])*
        $name:ident = $($spelling:literal)|+, $program:ident $(/ $attach:ident)?, $place:ident;
    )*) => {
        /// Supported kinds of program, named after their ELF sections.
        /// Choose the target when attaching.
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        #[non_exhaustive]
        pub enum ProgramSection {
            $(
                $(#[doc = $doc])*
                #[doc = concat!("\n\nELF section: ", $("`", $spelling, "` ",)+)]
                $name,
            )*
        }

        impl ProgramSection {
            /// Every kind.
            pub const ALL: &'static [Self] = &[$(Self::$name),*];

            const fn row(self) -> Row {
                match self {
                    $(Self::$name => Row {
                        names: &[$($spelling),+],
                        program: ProgramType::$program,
                        attach: sections!(@attach $($attach)?),
                        place: Place::$place,
                    },)*
                }
            }

            fn lookup(name: &str) -> Option<Self> {
                match name {
                    $($($spelling => Some(Self::$name),)+)*
                    _ => None,
                }
            }
        }
    };
    (@attach) => { None };
    (@attach $attach:ident) => { Some(AttachType::$attach) };
}

sections! {
    /// Entry to a kernel function.
    FEntry = "fentry", Tracing / FEntry, Function;
    /// Return from a kernel function.
    FExit = "fexit", Tracing / FExit, Function;
    /// Decide the result of a kernel function that permits it.
    ModifyReturn = "fmod_ret", Tracing / ModifyReturn, Function;
    /// Entry to and return from a kernel function, with shared state.
    FSession = "fsession", Tracing / FSession, Function;
    /// Entry to several kernel functions.
    FEntryMulti = "fentry.multi", Tracing / FEntryMulti, Functions;
    /// Return from several kernel functions.
    FExitMulti = "fexit.multi", Tracing / FExitMulti, Functions;
    /// Entry to and return from several kernel functions, with shared state.
    FSessionMulti = "fsession.multi", Tracing / FSessionMulti, Functions;
    /// Typed kernel tracepoint.
    BtfTracePoint = "tp_btf", Tracing / RawTp, TypedTracePoint;
    /// Walk over kernel objects, read as a file.
    Iterator = "iter", Tracing / Iter, Iterator;
    /// Replacement for a function of another BPF program.
    Extension = "freplace", Ext, Extension;
    /// Security decision for the whole system.
    Lsm = "lsm", Lsm / LsmMac, SecurityHook;
    /// Security decision for the members of a cgroup.
    LsmCgroup = "lsm_cgroup", Lsm / LsmCgroup, CgroupSecurityHook;

    /// Tracefs event.
    TracePoint = "tracepoint" | "tp", TracePoint, TracePoint;
    /// Raw tracepoint.
    RawTracePoint = "raw_tracepoint" | "raw_tp", RawTracePoint, RawTracePoint;
    /// Raw tracepoint whose buffer the program can change.
    RawTracePointWritable = "raw_tracepoint.w" | "raw_tp.w", RawTracePointWritable, RawTracePoint;
    /// Dynamic entry probe.
    KProbe = "kprobe", KProbe, KernelProbe;
    /// Dynamic return probe.
    KRetProbe = "kretprobe", KProbe, KernelProbe;
    /// Entry probe on many kernel functions with one link.
    KProbeMulti = "kprobe.multi", KProbe / KProbeMulti, KernelProbes;
    /// Return probe on many kernel functions with one link.
    KRetProbeMulti = "kretprobe.multi", KProbe / KProbeMulti, KernelProbes;
    /// Entry and return of many kernel functions, with shared state.
    KProbeSession = "kprobe.session", KProbe / KProbeSession, KernelProbes;
    /// Entry to a function in an executable or shared library.
    UProbe = "uprobe", KProbe, UserProbe;
    /// Return from a function in an executable or shared library.
    URetProbe = "uretprobe", KProbe, UserProbe;
    /// Entry probe on many application functions with one link.
    UProbeMulti = "uprobe.multi", KProbe / UProbeMulti, UserProbes;
    /// Return probe on many application functions with one link.
    URetProbeMulti = "uretprobe.multi", KProbe / UProbeMulti, UserProbes;
    /// Entry and return of many application functions, with shared state.
    UProbeSession = "uprobe.session", KProbe / UProbeSession, UserProbes;
    /// A statically defined application event.
    Usdt = "usdt", KProbe, StaticEvent;
    /// A performance counter sample.
    PerfEvent = "perf_event", PerfEvent, Counter;

    /// Socket filter.
    SocketFilter = "socket", SocketFilter, Socket;
    /// Choose the socket of a `SO_REUSEPORT` group for a packet.
    ReusePort = "sk_reuseport", SkReusePort / SkReusePortSelect, Socket;
    /// The same choice, also when a listening socket closes.
    ReusePortMigrate = "sk_reuseport/migrate", SkReusePort / SkReusePortSelectOrMigrate, Socket;
    /// Find the length of the next message in a TCP stream.
    StreamParser = "sk_skb/stream_parser", SkSkb / SkSkbStreamParser, SocketMap;
    /// Decide on a parsed message of a TCP stream.
    StreamVerdict = "sk_skb/stream_verdict", SkSkb / SkSkbStreamVerdict, SocketMap;
    /// Decide on data that a socket receives.
    SocketVerdict = "sk_skb/verdict", SkSkb / SkSkbVerdict, SocketMap;
    /// Decide on data that a socket sends.
    MessageVerdict = "sk_msg", SkMsg / SkMsgVerdict, SocketMap;
    /// Choose the local socket for an incoming connection or datagram.
    SocketLookup = "sk_lookup", SkLookup / SkLookup, Namespace;
    /// Parse packet headers into flow keys.
    FlowDissector = "flow_dissector", FlowDissector / FlowDissector, Namespace;

    /// Interface receive path before normal network processing.
    Xdp = "xdp", Xdp / Xdp, Receive;
    /// XDP for a packet redirected to a device, from a map entry.
    XdpDevMap = "xdp/devmap", Xdp / XdpDevMap, MapEntry;
    /// XDP for a packet redirected to a CPU, from a map entry.
    XdpCpuMap = "xdp/cpumap", Xdp / XdpCpuMap, MapEntry;
    /// Interface ingress through a TCX link.
    TcxIngress = "tcx/ingress", SchedCls / TcxIngress, TrafficControl;
    /// Interface egress through a TCX link.
    TcxEgress = "tcx/egress", SchedCls / TcxEgress, TrafficControl;
    /// Transmission by the primary device of a netkit pair.
    NetkitPrimary = "netkit/primary", SchedCls / NetkitPrimary, Netkit;
    /// Transmission by the peer device of a netkit pair.
    NetkitPeer = "netkit/peer", SchedCls / NetkitPeer, Netkit;
    /// Classifier of a traffic control qdisc.
    Classifier = "tc" | "classifier", SchedCls, Netlink;
    /// Traffic control action.
    Action = "action", SchedAct, Netlink;
    /// Netfilter hook.
    Netfilter = "netfilter", Netfilter / Netfilter, Netfilter;
    /// Packets that arrive through a route.
    RouteInput = "lwt_in", LwtIn, Netlink;
    /// Packets that leave through a route.
    RouteOutput = "lwt_out", LwtOut, Netlink;
    /// Packets that a route transmits, which the program can redirect.
    RouteTransmit = "lwt_xmit", LwtXmit, Netlink;
    /// Local action of an IPv6 segment routing endpoint.
    SegmentRouting = "lwt_seg6local", LwtSeg6local, Netlink;

    /// Ingress to sockets belonging to a cgroup.
    CgroupIngress = "cgroup_skb/ingress", CgroupSkb / CgroupInetIngress, Cgroup;
    /// Egress from sockets belonging to a cgroup.
    CgroupEgress = "cgroup_skb/egress", CgroupSkb / CgroupInetEgress, Cgroup;
    /// Creation of a socket.
    SocketCreate = "cgroup/sock_create" | "cgroup/sock", CgroupSock / CgroupInetSockCreate, Cgroup;
    /// Release of a socket.
    SocketRelease = "cgroup/sock_release", CgroupSock / CgroupInetSockRelease, Cgroup;
    /// After an IPv4 bind.
    PostBind4 = "cgroup/post_bind4", CgroupSock / CgroupInet4PostBind, Cgroup;
    /// After an IPv6 bind.
    PostBind6 = "cgroup/post_bind6", CgroupSock / CgroupInet6PostBind, Cgroup;
    /// IPv4 `bind`.
    Bind4 = "cgroup/bind4", CgroupSockAddr / CgroupInet4Bind, Cgroup;
    /// IPv6 `bind`.
    Bind6 = "cgroup/bind6", CgroupSockAddr / CgroupInet6Bind, Cgroup;
    /// IPv4 `connect`.
    Connect4 = "cgroup/connect4", CgroupSockAddr / CgroupInet4Connect, Cgroup;
    /// IPv6 `connect`.
    Connect6 = "cgroup/connect6", CgroupSockAddr / CgroupInet6Connect, Cgroup;
    /// Unix socket `connect`.
    ConnectUnix = "cgroup/connect_unix", CgroupSockAddr / CgroupUnixConnect, Cgroup;
    /// Unconnected IPv4 UDP send.
    SendMsg4 = "cgroup/sendmsg4", CgroupSockAddr / CgroupUdp4SendMsg, Cgroup;
    /// Unconnected IPv6 UDP send.
    SendMsg6 = "cgroup/sendmsg6", CgroupSockAddr / CgroupUdp6SendMsg, Cgroup;
    /// Unconnected Unix datagram send.
    SendMsgUnix = "cgroup/sendmsg_unix", CgroupSockAddr / CgroupUnixSendMsg, Cgroup;
    /// IPv4 UDP receive.
    RecvMsg4 = "cgroup/recvmsg4", CgroupSockAddr / CgroupUdp4RecvMsg, Cgroup;
    /// IPv6 UDP receive.
    RecvMsg6 = "cgroup/recvmsg6", CgroupSockAddr / CgroupUdp6RecvMsg, Cgroup;
    /// Unix datagram receive.
    RecvMsgUnix = "cgroup/recvmsg_unix", CgroupSockAddr / CgroupUnixRecvMsg, Cgroup;
    /// IPv4 `getpeername`.
    PeerName4 = "cgroup/getpeername4", CgroupSockAddr / CgroupInet4GetPeerName, Cgroup;
    /// IPv6 `getpeername`.
    PeerName6 = "cgroup/getpeername6", CgroupSockAddr / CgroupInet6GetPeerName, Cgroup;
    /// Unix socket `getpeername`.
    PeerNameUnix = "cgroup/getpeername_unix", CgroupSockAddr / CgroupUnixGetPeerName, Cgroup;
    /// IPv4 `getsockname`.
    SockName4 = "cgroup/getsockname4", CgroupSockAddr / CgroupInet4GetSockName, Cgroup;
    /// IPv6 `getsockname`.
    SockName6 = "cgroup/getsockname6", CgroupSockAddr / CgroupInet6GetSockName, Cgroup;
    /// Unix socket `getsockname`.
    SockNameUnix = "cgroup/getsockname_unix", CgroupSockAddr / CgroupUnixGetSockName, Cgroup;
    /// `getsockopt`.
    GetSockOpt = "cgroup/getsockopt", CgroupSockOpt / CgroupGetSockOpt, Cgroup;
    /// `setsockopt`.
    SetSockOpt = "cgroup/setsockopt", CgroupSockOpt / CgroupSetSockOpt, Cgroup;
    /// Access to a sysctl.
    Sysctl = "cgroup/sysctl", CgroupSysctl / CgroupSysctl, Cgroup;
    /// Access to a device node.
    Device = "cgroup/dev", CgroupDevice / CgroupDevice, Cgroup;
    /// TCP connection events.
    SockOps = "sockops", SockOps / CgroupSockOps, Cgroup;

    /// Decode pulses of an infrared receiver.
    Infrared = "lirc_mode2", LircMode2 / LircMode2, Infrared;
    /// One kernel callback of a structure.
    StructOps = "struct_ops", StructOps / StructOps, Callback;
    /// Program that a process runs directly.
    Syscall = "syscall", Syscall, Direct;
}

impl ProgramSection {
    /// Preferred ELF spelling, without a target.
    #[must_use]
    pub const fn name(self) -> &'static str {
        self.row().names[0]
    }

    /// The kernel's program type.
    #[must_use]
    pub const fn program_type(self) -> ProgramType {
        self.row().program
    }

    /// The kernel's attachment type, for program types that have several.
    #[must_use]
    pub const fn attach_type(self) -> Option<AttachType> {
        self.row().attach
    }

    /// Sort of place that this kind attaches to.
    #[must_use]
    pub const fn place(self) -> Place {
        self.row().place
    }

    /// Is this the return direction of a probe?
    #[must_use]
    pub const fn returns(self) -> bool {
        matches!(
            self,
            Self::KRetProbe | Self::URetProbe | Self::KRetProbeMulti | Self::URetProbeMulti
        )
    }

    /// Can a target follow the name, as in `kprobe/do_nanosleep`?
    const fn targeted(self) -> bool {
        matches!(
            self.place(),
            Place::Function
                | Place::Functions
                | Place::TypedTracePoint
                | Place::SecurityHook
                | Place::CgroupSecurityHook
                | Place::Iterator
                | Place::Extension
                | Place::TracePoint
                | Place::RawTracePoint
                | Place::KernelProbe
                | Place::KernelProbes
                | Place::UserProbe
                | Place::UserProbes
                | Place::StaticEvent
                | Place::Callback
        )
    }

    /// Can the kernel let such a program sleep, given a suitable target?
    const fn sleepable(self) -> bool {
        matches!(
            self.place(),
            Place::Function
                | Place::Functions
                | Place::TypedTracePoint
                | Place::SecurityHook
                | Place::Iterator
                | Place::TracePoint
                | Place::RawTracePoint
                | Place::UserProbe
                | Place::UserProbes
                | Place::StaticEvent
                | Place::Callback
        )
    }
}

/// What an object declares about one program.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct Entry {
    /// Kind of program.
    pub section: ProgramSection,

    /// The program can sleep, from an `.s` suffix. A
    /// [`ProgramSection::Syscall`] program always can.
    pub sleepable: bool,

    /// The XDP program accepts packets in several fragments, from a
    /// `.frags` suffix.
    pub fragments: bool,
}

impl From<ProgramSection> for Entry {
    fn from(section: ProgramSection) -> Self {
        Self {
            section,
            sleepable: matches!(section, ProgramSection::Syscall),
            fragments: false,
        }
    }
}

impl Entry {
    /// Read a section name such as `lsm.s/file_open` or `xdp.frags/devmap`.
    /// An unknown name or suffix yields `None`.
    pub(super) fn parse(name: &str) -> Option<Self> {
        let (head, rest) = match name.split_once('/') {
            Some((head, rest)) => (head, Some(rest)),
            None => (name, None),
        };
        let (base, sleepable) = match head.strip_suffix(".s") {
            Some(base) => (base, true),
            None => (head, false),
        };
        let (base, fragments) = match base.strip_suffix(".frags") {
            Some(base) => (base, true),
            None => (base, false),
        };
        let section = if !sleepable && !fragments {
            if let Some(exact) = ProgramSection::lookup(name) {
                exact
            } else if rest.is_some() {
                ProgramSection::lookup(base).filter(|s| s.targeted())?
            } else {
                return None;
            }
        } else if fragments && !sleepable && base == "xdp" && rest == Some("devmap") {
            ProgramSection::XdpDevMap
        } else if fragments && !sleepable && base == "xdp" && rest == Some("cpumap") {
            ProgramSection::XdpCpuMap
        } else {
            ProgramSection::lookup(base).filter(|s| rest.is_none() || s.targeted())?
        };
        if (sleepable && !section.sleepable())
            || (fragments && section.program_type() != ProgramType::Xdp)
        {
            return None;
        }
        let plain = Self::from(section);
        Some(Self {
            sleepable: sleepable || plain.sleepable,
            fragments,
            ..plain
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn the_table_covers_every_program_and_attachment_type_of_the_kernel() {
        let sections = ProgramSection::ALL;
        let programs: BTreeSet<_> = sections.iter().map(|s| s.program_type()).collect();
        assert!(programs.iter().eq(ProgramType::ALL));
        let attached: BTreeSet<_> = sections.iter().filter_map(|s| s.attach_type()).collect();
        let missing: Vec<_> = AttachType::ALL
            .iter()
            .filter(|a| !attached.contains(a))
            .collect();

        // Used only to create a link. The kernel infers it from the program.
        assert_eq!(missing, [&AttachType::PerfEvent]);
    }

    #[test]
    fn every_spelling_names_its_own_section() {
        let mut seen = BTreeSet::new();
        for &section in ProgramSection::ALL {
            for name in section.row().names {
                assert!(seen.insert(*name), "{name} appears twice");
                assert_eq!(Entry::parse(name), Some(section.into()), "{name}");
            }
        }
        // Independent mapping assertions so swapped table rows fail on the host.
    }

    #[test]
    fn pinned_section_mappings_match_kernel_uapi() {
        use AttachType as A;
        use ProgramSection as S;
        use ProgramType as P;
        for &(spelling, section, program, attach) in &[
            ("fentry/foo", S::FEntry, P::Tracing, Some(A::FEntry)),
            ("fexit/foo", S::FExit, P::Tracing, Some(A::FExit)),
            ("kprobe/foo", S::KProbe, P::KProbe, None),
            ("kretprobe/foo", S::KRetProbe, P::KProbe, None),
            ("xdp", S::Xdp, P::Xdp, Some(A::Xdp)),
            ("xdp/devmap", S::XdpDevMap, P::Xdp, Some(A::XdpDevMap)),
            ("xdp/cpumap", S::XdpCpuMap, P::Xdp, Some(A::XdpCpuMap)),
            (
                "tcx/ingress",
                S::TcxIngress,
                P::SchedCls,
                Some(A::TcxIngress),
            ),
            ("tcx/egress", S::TcxEgress, P::SchedCls, Some(A::TcxEgress)),
            (
                "cgroup_skb/ingress",
                S::CgroupIngress,
                P::CgroupSkb,
                Some(A::CgroupInetIngress),
            ),
            (
                "cgroup_skb/egress",
                S::CgroupEgress,
                P::CgroupSkb,
                Some(A::CgroupInetEgress),
            ),
            (
                "cgroup/connect4",
                S::Connect4,
                P::CgroupSockAddr,
                Some(A::CgroupInet4Connect),
            ),
            (
                "cgroup/connect6",
                S::Connect6,
                P::CgroupSockAddr,
                Some(A::CgroupInet6Connect),
            ),
            (
                "cgroup/bind4",
                S::Bind4,
                P::CgroupSockAddr,
                Some(A::CgroupInet4Bind),
            ),
            (
                "cgroup/bind6",
                S::Bind6,
                P::CgroupSockAddr,
                Some(A::CgroupInet6Bind),
            ),
            ("lsm/file_open", S::Lsm, P::Lsm, Some(A::LsmMac)),
            (
                "struct_ops/foo",
                S::StructOps,
                P::StructOps,
                Some(A::StructOps),
            ),
            ("syscall", S::Syscall, P::Syscall, None),
        ] {
            let entry = Entry::parse(spelling).expect(spelling);
            assert_eq!(entry.section, section, "{spelling}");
            assert_eq!(section.program_type(), program, "{spelling}");
            assert_eq!(section.attach_type(), attach, "{spelling}");
        }
    }

    #[test]
    fn suffixes_are_flags_only_where_the_kernel_has_them() {
        let entry = Entry::parse("lsm.s/file_open").unwrap();
        assert_eq!(
            (entry.section, entry.sleepable),
            (ProgramSection::Lsm, true)
        );
        let entry = Entry::parse("uprobe.multi.s").unwrap();
        assert_eq!(entry.section, ProgramSection::UProbeMulti);
        let entry = Entry::parse("xdp.frags/devmap").unwrap();
        assert_eq!(
            (entry.section, entry.fragments, entry.sleepable),
            (ProgramSection::XdpDevMap, true, false)
        );
        for name in [
            "",
            "xdp.s",
            "tc.frags",
            "kprobe.s/f",
            "tcx",
            "tcx/other",
            "xdp/other",
            "cgroup/x",
            "sockops/x",
            "fentryx",
            "fentry.frags/f",
            "fentry.x/f",
        ] {
            assert_eq!(Entry::parse(name), None, "{name}");
        }
    }
}
