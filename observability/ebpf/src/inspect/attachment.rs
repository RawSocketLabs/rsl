//! Where a link attaches its program.

use std::ffi::OsString;
use std::io;
use std::num::{NonZeroU32, NonZeroU64};
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use crate::inspect;
use crate::program::{Link, ProgramFd, Protocol, Stage};
use crate::sys::info::{self, RawIterScope, RawLinkDetail, RawPerfEvent};
use crate::sys::query::{self, LinkAnswer};
use crate::uapi::{AttachType, LinkType};

/// What Linux tells about one link.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct LinkInfo {
    /// ID while the link exists.
    pub id: u32,

    /// ID of the program that runs, if the link has a single one.
    pub program: Option<NonZeroU32>,

    /// Kind of link, or `None` for one newer than this crate.
    pub kind: Option<LinkType>,

    /// Where the program runs.
    pub attachment: Attachment,
}

/// A place where a program runs, as Linux describes it afterwards. A
/// [`Hook`](crate::program::Hook) chooses such a place.
///
/// Addresses are zero for a process that must not see them. A cookie is zero
/// if there is none. A field that the running kernel does not know is zero or
/// empty too.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Attachment {
    /// An untyped tracepoint, or a typed one opened by its name.
    RawTracePoint {
        /// Name of the tracepoint.
        name: String,

        /// Number that the program can read.
        cookie: u64,
    },

    /// A function, typed tracepoint or security hook that BTF describes, or
    /// the function that an `freplace` program replaced.
    Function {
        /// Which of them. `None` if the program replaces a function of another
        /// program, or for a kind newer than this crate.
        kind: Option<AttachType>,

        /// ID of the program with the function. For a function of the kernel
        /// it is the ID of the type information.
        object: u32,

        /// Type ID of the function.
        function: u32,

        /// Number that the program can read.
        cookie: u64,
    },

    /// Several functions that BTF describes.
    Functions {
        /// Start, return or both.
        kind: Option<AttachType>,

        /// ID of the type information.
        types: u32,

        /// The functions.
        functions: Vec<TracedFunction>,
    },

    /// A hook of a cgroup and the groups in it.
    Cgroup {
        /// Inode number of the group's directory. `None` once the group ended.
        cgroup: Option<NonZeroU64>,

        /// The hook.
        kind: Option<AttachType>,
    },

    /// A walk over objects of the kernel.
    Iterator {
        /// Kind of object, such as `task`.
        objects: String,

        /// Which of them.
        scope: IteratorScope,
    },

    /// A network namespace.
    Namespace {
        /// Inode number of the namespace, as in `/proc/self/ns/net`. Zero once
        /// it ended.
        inode: u32,

        /// The hook.
        kind: Option<AttachType>,
    },

    /// Packets that an interface receives, before the network stack.
    Xdp {
        /// The interface. `None` once it ended.
        interface: Option<NonZeroU32>,
    },

    /// A structure of functions (`struct_ops`).
    Structure {
        /// ID of the map with the structure. Zero once it was detached.
        map: u32,

        /// Inode number of the directory of the cgroup that it is for. `None`
        /// for a structure that is not for a cgroup, and once the group ended.
        cgroup: Option<NonZeroU64>,
    },

    /// A packet filter.
    Netfilter {
        /// Protocol of the packets.
        protocol: Protocol,

        /// Point on the way of a packet.
        stage: Stage,

        /// Lower runs first.
        priority: i32,

        /// Fragments are joined first.
        defragment: bool,
    },

    /// The start or the return of a kernel function, or an instruction in it.
    KProbe {
        /// Name of the function, empty if the probe has only an address.
        function: String,

        /// Offset in the function.
        offset: u64,

        /// Address in the kernel. If the function starts with `endbr64`, a probe
        /// on its start goes behind that instruction.
        address: u64,

        /// Runs when the function returns.
        returns: bool,

        /// Calls that ran no program, since another probe was running or too
        /// many calls waited for their return.
        missed: u64,

        /// Number that the program can read.
        cookie: u64,
    },

    /// Several kernel functions.
    KProbes {
        /// The functions.
        functions: Vec<ProbedFunction>,

        /// Runs only when the function returns.
        returns: bool,

        /// Calls that ran no program.
        missed: u64,
    },

    /// An address in an application file.
    UProbe {
        /// The file, as its loader named it. This library names an open file
        /// under `/proc/self/fd`, which only the loading process can follow.
        file: PathBuf,

        /// Offset in the file.
        offset: u64,

        /// Offset of the counter of a marker (USDT).
        counter: u64,

        /// Runs when the function returns.
        returns: bool,

        /// Number that the program can read.
        cookie: u64,
    },

    /// Several addresses in one application file.
    UProbes {
        /// The file.
        file: PathBuf,

        /// The addresses.
        probes: Vec<ProbedAddress>,

        /// Runs only when the function returns.
        returns: bool,

        /// The only process that triggers it.
        process: Option<NonZeroU32>,
    },

    /// An event of tracefs.
    TracePoint {
        /// Name without the category.
        name: String,

        /// Number that the program can read.
        cookie: u64,
    },

    /// A performance counter.
    PerfEvent {
        /// `type` in `perf_event_attr`. For the CPU and task clocks, Linux
        /// gives the number under which it registered that clock instead.
        kind: u32,

        /// `config` in `perf_event_attr`.
        config: u64,

        /// Number that the program can read.
        cookie: u64,
    },

    /// The TCX chain of an interface.
    Tcx {
        /// The interface. `None` once it ended.
        interface: Option<NonZeroU32>,

        /// The direction.
        kind: Option<AttachType>,
    },

    /// A netkit device.
    Netkit {
        /// The end whose packets the program sees, which is not the primary
        /// interface for [`AttachType::NetkitPeer`]. `None` once it is gone.
        interface: Option<NonZeroU32>,

        /// Which end that is.
        kind: Option<AttachType>,
    },

    /// The sockets in a map.
    SocketMap {
        /// ID of the map. Zero once it ended.
        map: u32,

        /// The hook.
        kind: Option<AttachType>,
    },

    /// Something that this crate or the running kernel does not describe.
    Unknown,
}

/// One function of [`Attachment::Functions`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TracedFunction {
    /// Type ID of the function.
    pub function: u32,

    /// Address in the kernel.
    pub address: u64,

    /// Number that the program can read.
    pub cookie: u64,
}

/// One function of [`Attachment::KProbes`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProbedFunction {
    /// Address in the kernel.
    pub address: u64,

    /// Number that the program can read.
    pub cookie: u64,
}

/// One address of [`Attachment::UProbes`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProbedAddress {
    /// Offset in the file.
    pub offset: u64,

    /// Offset of the counter of a marker (USDT).
    pub counter: u64,

    /// Number that the program can read.
    pub cookie: u64,
}

/// Which objects an [`Attachment::Iterator`] walks over.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum IteratorScope {
    /// All of them.
    All,

    /// The entries of the map with this ID.
    Map(u32),

    /// Cgroups from this one on.
    Cgroup {
        /// Inode number of the group's directory.
        cgroup: u64,

        /// `enum bpf_cgroup_iter_order`.
        order: u32,
    },

    /// One thread.
    Thread(NonZeroU32),

    /// The threads of one process.
    Process(NonZeroU32),
}

/// A program behind a descriptor of some process.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct Opened {
    /// ID of the program.
    pub program: u32,

    /// Where it runs. Cookies and missed calls are always zero here.
    pub attachment: Attachment,
}

impl Link {
    /// What Linux tells about this link.
    ///
    /// ```no_run
    /// use rsl_ebpf::inspect::{self, Attachment};
    ///
    /// for link in inspect::links() {
    ///     let info = link?.info()?;
    ///     if let Attachment::Xdp { interface } = info.attachment {
    ///         println!("program {:?} on interface {interface:?}", info.program);
    ///     }
    /// }
    /// # Ok::<_, std::io::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns kernel errors.
    pub fn info(&self) -> io::Result<LinkInfo> {
        Ok(describe(query::link(self.as_fd())?))
    }

    /// Open the program that runs.
    ///
    /// # Errors
    ///
    /// Reports `NotFound` for a link without a program of its own, such as
    /// one of a structure of functions. Returns other kernel errors, for
    /// example without `CAP_SYS_ADMIN`.
    pub fn program(&self) -> io::Result<ProgramFd> {
        inspect::program(self.program_id()?)
    }
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

fn path(bytes: Vec<u8>) -> PathBuf {
    OsString::from_vec(bytes).into()
}

fn scope(raw: RawIterScope) -> IteratorScope {
    match raw {
        RawIterScope::Map(id) => IteratorScope::Map(id),
        RawIterScope::Cgroup { cgroup, order } => IteratorScope::Cgroup { cgroup, order },
        RawIterScope::Thread(tid) => IteratorScope::Thread(tid),
        RawIterScope::Process(pid) => IteratorScope::Process(pid),
        RawIterScope::All => IteratorScope::All,
    }
}

fn perf_event(raw: RawPerfEvent) -> Attachment {
    match raw {
        RawPerfEvent::UProbe {
            file,
            offset,
            counter,
            returns,
            cookie,
        } => Attachment::UProbe {
            file: path(file),
            offset,
            counter,
            returns,
            cookie,
        },
        RawPerfEvent::KProbe {
            function,
            offset,
            address,
            returns,
            missed,
            cookie,
        } => Attachment::KProbe {
            function: text(function),
            offset,
            address,
            returns,
            missed,
            cookie,
        },
        RawPerfEvent::TracePoint { name, cookie } => Attachment::TracePoint {
            name: text(name),
            cookie,
        },
        RawPerfEvent::Event {
            config,
            kind,
            cookie,
        } => Attachment::PerfEvent {
            config,
            kind,
            cookie,
        },
        RawPerfEvent::Unknown => Attachment::Unknown,
    }
}

fn netfilter(pf: u32, hooknum: u32, priority: i32, flags: u32) -> Attachment {
    let protocol = match pf {
        2 => Protocol::Ipv4,
        10 => Protocol::Ipv6,
        _ => return Attachment::Unknown,
    };
    let stage = match hooknum {
        0 => Stage::PreRouting,
        1 => Stage::LocalIn,
        2 => Stage::Forward,
        3 => Stage::LocalOut,
        4 => Stage::PostRouting,
        _ => return Attachment::Unknown,
    };
    Attachment::Netfilter {
        protocol,
        stage,
        priority,
        defragment: flags & 1 != 0,
    }
}

fn describe(answer: LinkAnswer) -> LinkInfo {
    let raw = info::link_info(answer);
    let attachment = match raw.detail {
        RawLinkDetail::RawTracePoint { name, cookie } => Attachment::RawTracePoint {
            name: text(name),
            cookie,
        },
        RawLinkDetail::Tracing {
            kind,
            object,
            function,
            cookie,
        } => Attachment::Function {
            kind,
            object,
            function,
            cookie,
        },
        RawLinkDetail::TracingMulti {
            kind,
            types,
            functions,
        } => Attachment::Functions {
            kind,
            types,
            functions: functions
                .into_iter()
                .map(|(function, address, cookie)| TracedFunction {
                    function,
                    address,
                    cookie,
                })
                .collect(),
        },
        RawLinkDetail::Cgroup { cgroup, kind } => Attachment::Cgroup { cgroup, kind },
        RawLinkDetail::Iter { objects, scope: s } => Attachment::Iterator {
            scope: scope(s),
            objects: text(objects),
        },
        RawLinkDetail::Netns { inode, kind } => Attachment::Namespace { inode, kind },
        RawLinkDetail::Xdp { interface } => Attachment::Xdp { interface },
        RawLinkDetail::PerfEvent(event) => perf_event(event),
        RawLinkDetail::KProbeMulti {
            returns,
            missed,
            functions,
        } => Attachment::KProbes {
            returns,
            missed,
            functions: functions
                .into_iter()
                .map(|(address, cookie)| ProbedFunction { address, cookie })
                .collect(),
        },
        RawLinkDetail::UProbeMulti {
            file,
            returns,
            process,
            probes,
        } => Attachment::UProbes {
            returns,
            process,
            probes: probes
                .into_iter()
                .map(|(offset, counter, cookie)| ProbedAddress {
                    offset,
                    counter,
                    cookie,
                })
                .collect(),
            file: path(file),
        },
        RawLinkDetail::StructOps { map, cgroup } => Attachment::Structure { map, cgroup },
        RawLinkDetail::Netfilter {
            pf,
            hooknum,
            priority,
            flags,
        } => netfilter(pf, hooknum, priority, flags),
        RawLinkDetail::Tcx { interface, kind } => Attachment::Tcx { interface, kind },
        RawLinkDetail::Netkit { interface, kind } => Attachment::Netkit { interface, kind },
        RawLinkDetail::SockMap { map, kind } => Attachment::SocketMap { map, kind },
        RawLinkDetail::Unknown => Attachment::Unknown,
    };
    LinkInfo {
        id: raw.id,
        program: raw.program,
        kind: raw.kind,
        attachment,
    }
}

/// Read `enum bpf_task_fd_type`.
pub(super) fn opened(answer: query::Opened) -> Opened {
    let query::Opened {
        program,
        kind,
        name,
        offset,
        address,
    } = answer;
    let attachment = match kind {
        0 => Attachment::RawTracePoint {
            name: text(name),
            cookie: 0,
        },
        1 => Attachment::TracePoint {
            name: text(name),
            cookie: 0,
        },
        2 | 3 => Attachment::KProbe {
            function: text(name),
            offset,
            address,
            returns: kind == 3,
            missed: 0,
            cookie: 0,
        },
        4 | 5 => Attachment::UProbe {
            file: path(name),
            offset,
            // Linux has one field for both.
            counter: address,
            returns: kind == 5,
            cookie: 0,
        },
        _ => Attachment::Unknown,
    };
    Opened {
        program,
        attachment,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::Buffer;

    /// An answer with these 32-bit fields.
    fn answer(fields: &[(usize, u32)], name: &[u8], words: [Vec<u64>; 3]) -> LinkAnswer {
        let mut data = Buffer([0; query::LINK]);
        for &(at, value) in fields {
            data.0[at..at + 4].copy_from_slice(&value.to_ne_bytes());
        }
        LinkAnswer {
            data,
            name: name.to_vec(),
            words,
        }
    }

    /// The place of a link of this kind.
    fn at(kind: LinkType, fields: &[(usize, u32)], name: &[u8]) -> Attachment {
        let mut fields = fields.to_vec();
        fields.push((0, kind.number()));
        describe(answer(&fields, name, Default::default())).attachment
    }

    #[test]
    fn a_link_of_a_newer_kernel_keeps_its_identity() {
        let info = describe(answer(
            &[(0, 9999), (4, 5), (8, 6)],
            b"",
            Default::default(),
        ));
        assert_eq!((info.id, info.program), (5, NonZeroU32::new(6)));
        assert_eq!((info.kind, info.attachment), (None, Attachment::Unknown));
    }

    #[test]
    fn iterators_say_which_objects_they_walk() {
        let scope = |name: &[u8], fields: &[(usize, u32)]| {
            let Attachment::Iterator { scope, .. } = at(LinkType::Iter, fields, name) else {
                panic!("not an iterator");
            };
            scope
        };
        assert_eq!(scope(b"bpf_map_elem", &[(28, 4)]), IteratorScope::Map(4));
        assert_eq!(scope(b"bpf_map", &[(28, 4)]), IteratorScope::All);
        assert_eq!(scope(b"task", &[]), IteratorScope::All);
        let seven = NonZeroU32::new(7).unwrap();
        assert_eq!(scope(b"task", &[(32, 7)]), IteratorScope::Thread(seven));
        assert_eq!(
            scope(b"task_file", &[(36, 7)]),
            IteratorScope::Process(seven)
        );
        assert_eq!(
            scope(b"cgroup", &[(32, 9), (40, 3)]),
            IteratorScope::Cgroup {
                cgroup: 9,
                order: 3
            }
        );
    }

    #[test]
    fn traced_functions_have_ids_of_half_a_word() {
        let mut pair = [0; 8];
        pair[..4].copy_from_slice(&11u32.to_ne_bytes());
        pair[4..].copy_from_slice(&12u32.to_ne_bytes());
        let third = u64::from_ne_bytes([13u32.to_ne_bytes(), [0; 4]].concat().try_into().unwrap());

        // Room for three IDs in three words, of which half stay empty.
        let words = [
            vec![u64::from_ne_bytes(pair), third, 0],
            vec![1, 2, 3],
            vec![4, 5, 6],
        ];
        let Attachment::Functions {
            functions: seen, ..
        } = describe(answer(&[(0, LinkType::TracingMulti.number())], b"", words)).attachment
        else {
            panic!("not tracing multi");
        };
        let seen: Vec<_> = (seen.iter().map(|f| (f.function, f.address, f.cookie))).collect();
        assert_eq!(seen, [(11, 1, 4), (12, 2, 5), (13, 3, 6)]);
    }

    #[test]
    fn perf_events_are_told_apart() {
        let probe = |kind| at(LinkType::PerfEvent, &[(16, kind), (36, 8)], b"name");
        assert!(matches!(
            probe(1),
            Attachment::UProbe {
                returns: false,
                offset: 8,
                ..
            }
        ));
        assert!(matches!(probe(2), Attachment::UProbe { returns: true, .. }));
        assert!(matches!(
            probe(3),
            Attachment::KProbe {
                returns: false,
                offset: 8,
                ..
            }
        ));
        assert!(matches!(probe(4), Attachment::KProbe { returns: true, .. }));
        assert!(matches!(probe(5), Attachment::TracePoint { name, .. } if name == "name"));
        assert_eq!(
            at(LinkType::PerfEvent, &[(16, 6), (24, 3), (32, 1)], b""),
            Attachment::PerfEvent {
                kind: 1,
                config: 3,
                cookie: 0
            }
        );
        assert_eq!(probe(0), Attachment::Unknown);
    }

    #[test]
    fn a_probe_behind_a_descriptor_keeps_its_counter() {
        for (kind, returns) in [(4, false), (5, true)] {
            let answer = query::Opened {
                program: 3,
                kind,
                name: b"/bin/true".to_vec(),
                offset: 16,
                address: 32,
            };
            let expected = Attachment::UProbe {
                file: "/bin/true".into(),
                offset: 16,
                counter: 32,
                returns,
                cookie: 0,
            };
            assert_eq!(opened(answer).attachment, expected);
        }
    }

    #[test]
    fn a_packet_filter_has_a_signed_priority() {
        let fields = [(16, 10), (20, 3), (24, (-5i32).cast_unsigned()), (28, 1)];
        assert_eq!(
            at(LinkType::Netfilter, &fields, b""),
            Attachment::Netfilter {
                protocol: Protocol::Ipv6,
                stage: Stage::LocalOut,
                priority: -5,
                defragment: true
            }
        );
        assert_eq!(
            at(LinkType::Netfilter, &[(16, 7)], b""),
            Attachment::Unknown
        );
    }
}
