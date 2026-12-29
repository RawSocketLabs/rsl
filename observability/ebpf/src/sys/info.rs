//! Decoding of Linux `struct bpf_map_info`, `struct bpf_prog_info` and
//! `struct bpf_link_info` buffers. All UAPI struct offsets live here.

use std::num::{NonZeroU32, NonZeroU64};
use std::time::Duration;

use super::Buffer;
use super::query::{LINK, LinkAnswer};
use crate::uapi::{AttachType, LinkType, ProgramType};

/// Size of `struct bpf_map_info` through `map_extra`.
pub(crate) const MAP_INFO: usize = 88;

/// Size of `struct bpf_prog_info` without its trailing padding.
pub(crate) const PROG_INFO: usize = 232;

/// Decoded network namespace identity (`netns_dev`, `netns_ino`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RawNamespace {
    /// Device number of the network namespace filesystem (`netns_dev`).
    pub device: u64,

    /// Inode number of the network namespace (`netns_ino`).
    pub inode: u64,
}

impl RawNamespace {
    /// Decode a `(netns_dev, netns_ino)` pair at byte offset `at`.
    fn decode<const N: usize>(info: &Buffer<N>, at: usize) -> Option<Self> {
        let device = info.wide(at); // netns_dev
        let inode = info.wide(at + 8); // netns_ino
        (inode != 0).then_some(Self { device, inode })
    }
}

/// Decoded `struct bpf_map_info`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RawMapInfo {
    /// Kernel map ID (`id`).
    pub id: u32,

    /// Hardware offload interface index (`ifindex`).
    pub interface: Option<NonZeroU32>,

    /// Hardware offload network namespace (`netns_dev`, `netns_ino`).
    pub namespace: Option<RawNamespace>,

    /// BTF type ID for a `struct_ops` value (`btf_vmlinux_value_type_id`).
    pub kernel_value_type: Option<NonZeroU32>,

    /// Object BTF ID (`btf_id`).
    pub types: Option<NonZeroU32>,

    /// BTF key type ID (`btf_key_type_id`).
    pub key_type: u32,

    /// BTF value type ID (`btf_value_type_id`).
    pub value_type: u32,

    /// Kernel/module BTF ID for a `struct_ops` value (`btf_vmlinux_id`).
    pub kernel_types: Option<NonZeroU32>,

    /// Map-specific extra parameter (`map_extra`).
    pub extra: u64,
}

/// Decode `struct bpf_map_info` from a raw kernel buffer.
pub(crate) fn map_info(info: &Buffer<MAP_INFO>) -> RawMapInfo {
    let id = |at| NonZeroU32::new(info.word(at));
    RawMapInfo {
        id: info.word(4),                          // id
        interface: id(40),                         // ifindex
        kernel_value_type: id(44),                 // btf_vmlinux_value_type_id
        namespace: RawNamespace::decode(info, 48), // netns_dev (48), netns_ino (56)
        types: id(64),                             // btf_id
        key_type: info.word(68),                   // btf_key_type_id
        value_type: info.word(72),                 // btf_value_type_id
        kernel_types: id(76),                      // btf_vmlinux_id
        extra: info.wide(80),                      // map_extra
    }
}

/// Decoded `struct bpf_prog_info` runtime statistics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RawProgramStats {
    /// Kernel program ID (`id`).
    pub id: u32,

    /// Cumulative execution time (`run_time_ns`).
    pub runtime: Duration,

    /// Cumulative run count (`run_cnt`).
    pub runs: u64,

    /// Recursion-avoidance skip count (`recursion_misses`), if reported.
    pub recursion_misses: Option<u64>,
}

/// Decode runtime statistics from `struct bpf_prog_info`.
pub(crate) fn program_stats(info: &Buffer<PROG_INFO>, written: u32) -> RawProgramStats {
    RawProgramStats {
        id: info.word(4),                                           // id
        runtime: Duration::from_nanos(info.wide(192)),              // run_time_ns
        runs: info.wide(200),                                       // run_cnt
        recursion_misses: (written >= 216).then(|| info.wide(208)), // recursion_misses
    }
}

/// Decoded `struct bpf_prog_info` metadata fields.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RawProgramInfo {
    /// Kernel program ID (`id`).
    pub id: u32,

    /// Program type (`type`).
    pub kind: Option<ProgramType>,

    /// Kernel program name bytes up to the first NUL (`name[16]`).
    pub name: String,

    /// Program instruction digest (`tag[8]`).
    pub tag: [u8; 8],

    /// Boot-relative load timestamp (`load_time`).
    pub loaded: Duration,

    /// Creator UID (`created_by_uid`).
    pub user: u32,

    /// Hardware offload interface index (`ifindex`).
    pub interface: Option<NonZeroU32>,

    /// Hardware offload network namespace (`netns_dev`, `netns_ino`).
    pub namespace: Option<RawNamespace>,

    /// GPL compatibility bit (`gpl_compatible`).
    pub gpl: bool,

    /// Attached object BTF ID (`btf_id`).
    pub types: Option<NonZeroU32>,

    /// Target BTF object and type ID (`attach_btf_obj_id`, `attach_btf_id`).
    pub target: Option<(u32, u32)>,

    /// Verifier instruction count (`verified_insns`).
    pub verified_instructions: u32,
}

/// Decode `struct bpf_prog_info` from a raw kernel buffer.
pub(crate) fn program_info(info: &Buffer<PROG_INFO>) -> RawProgramInfo {
    let name = info.0[64..80] // name[16]
        .split(|&b| b == 0)
        .next()
        .unwrap_or_default();
    RawProgramInfo {
        id: info.word(4),                             // id
        kind: ProgramType::from_number(info.word(0)), // type
        name: String::from_utf8_lossy(name).into_owned(),
        tag: info.0[8..16].try_into().expect("eight bytes"), // tag[8]
        loaded: Duration::from_nanos(info.wide(40)),         // load_time
        user: info.word(48),                                 // created_by_uid
        interface: NonZeroU32::new(info.word(80)),           // ifindex
        namespace: RawNamespace::decode(info, 88),           // netns_dev (88), netns_ino (96)
        // One bit, whose place in the word depends on the byte order.
        gpl: info.word(84) != 0,                // gpl_compatible
        types: NonZeroU32::new(info.word(128)), // btf_id
        target: (info.word(224) != 0).then(|| {
            (
                info.word(220), // attach_btf_obj_id
                info.word(224), // attach_btf_id
            )
        }),
        verified_instructions: info.word(216), // verified_insns
    }
}

/// Return the object BTF ID (`btf_id`) from `struct bpf_prog_info`.
pub(crate) fn program_btf_id(info: &Buffer<PROG_INFO>) -> Option<NonZeroU32> {
    NonZeroU32::new(info.word(128)) // btf_id
}

/// Verify a pinned tracing program's `struct bpf_prog_info` and return
/// `(id, attach_btf_id)` when it is a `BPF_PROG_TYPE_TRACING` program.
pub(crate) fn tracing_program_identity(
    info: &Buffer<PROG_INFO>,
    written: u32,
) -> Option<(u32, u32)> {
    let valid = written >= 228
        && info.word(0) == ProgramType::Tracing.number() // type
        && info.word(4) != 0; // id
    valid.then(|| (info.word(4), info.word(224))) // id, attach_btf_id
}

/// Check whether a 16-byte `struct bpf_link_info` prefix is a tracing link for `program`.
pub(crate) fn is_tracing_link_for(info: &Buffer<16>, program: u32) -> bool {
    info.word(0) == LinkType::Tracing.number() // type
        && info.word(8) == program // prog_id
}

/// Read `perf_event.kprobe.missed` from a `struct bpf_link_info` for a kretprobe link.
pub(crate) fn kretprobe_missed(info: &Buffer<56>, written: u32, program: u32) -> Option<u64> {
    // BPF_PERF_EVENT_KRETPROBE = 4
    const PERF_KRETPROBE: u32 = 4;
    (written >= 56
        && program != 0
        && info.word(0) == LinkType::PerfEvent.number() // type
        && info.word(8) == program // prog_id
        && info.word(16) == PERF_KRETPROBE) // perf_event.type
        .then(|| info.wide(48)) // perf_event.kprobe.missed
}

/// Decoded iterator scope from `bpf_link_info.iter`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RawIterScope {
    /// Map iterator (`iter.map.map_id`).
    Map(u32),

    /// Cgroup iterator (`iter.cgroup.cgroup_id`, `iter.cgroup.order`).
    Cgroup {
        /// Cgroup ID.
        cgroup: u64,

        /// Traversal order.
        order: u32,
    },

    /// Thread-scoped task iterator (`iter.task.tid`).
    Thread(NonZeroU32),

    /// Process-scoped task iterator (`iter.task.pid`).
    Process(NonZeroU32),

    /// Unscoped iterator.
    All,
}

/// Decoded `bpf_link_info.perf_event` union.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum RawPerfEvent {
    /// Uprobe or uretprobe (`BPF_PERF_EVENT_UPROBE = 1`, `URETPROBE = 2`).
    UProbe {
        /// File path bytes (`uprobe.file_name`).
        file: Vec<u8>,

        /// Byte offset in the file (`uprobe.offset`).
        offset: u64,

        /// Semaphore offset (`uprobe.ref_ctr_offset`).
        counter: u64,

        /// Whether this is a return probe.
        returns: bool,

        /// Attach cookie (`uprobe.cookie`).
        cookie: u64,
    },

    /// Kprobe or kretprobe (`BPF_PERF_EVENT_KPROBE = 3`, `KRETPROBE = 4`).
    KProbe {
        /// Function name bytes (`kprobe.func_name`).
        function: Vec<u8>,

        /// Byte offset (`kprobe.offset`).
        offset: u64,

        /// Kernel address (`kprobe.addr`).
        address: u64,

        /// Whether this is a return probe.
        returns: bool,

        /// Missed-hit counter (`kprobe.missed`).
        missed: u64,

        /// Attach cookie (`kprobe.cookie`).
        cookie: u64,
    },

    /// Tracepoint (`BPF_PERF_EVENT_TRACEPOINT = 5`).
    TracePoint {
        /// Tracepoint name bytes (`tracepoint.tp_name`).
        name: Vec<u8>,

        /// Attach cookie (`tracepoint.cookie`).
        cookie: u64,
    },

    /// Hardware or software perf event (`BPF_PERF_EVENT_EVENT = 6`).
    Event {
        /// Event config (`event.config`).
        config: u64,

        /// Event type (`event.type`).
        kind: u32,

        /// Attach cookie (`event.cookie`).
        cookie: u64,
    },

    /// Unrecognized `perf_event.type`.
    Unknown,
}

/// Decoded variant-specific payload of `struct bpf_link_info`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum RawLinkDetail {
    /// `bpf_link_info.raw_tracepoint`.
    RawTracePoint {
        /// Tracepoint name bytes (`raw_tracepoint.tp_name`).
        name: Vec<u8>,

        /// Attach cookie (`raw_tracepoint.cookie`).
        cookie: u64,
    },

    /// `bpf_link_info.tracing`.
    Tracing {
        /// Attach type (`tracing.attach_type`).
        kind: Option<AttachType>,

        /// Target BTF object or program ID (`tracing.target_obj_id`).
        object: u32,

        /// Target BTF type ID (`tracing.target_btf_id`).
        function: u32,

        /// Attach cookie (`tracing.cookie`).
        cookie: u64,
    },

    /// `bpf_link_info.tracing_multi`.
    TracingMulti {
        /// Attach type (`tracing_multi.attach_type`).
        kind: Option<AttachType>,

        /// Target BTF object ID (`tracing_multi.target_obj_id`).
        types: u32,

        /// Triples of `(btf_id, address, cookie)`.
        functions: Vec<(u32, u64, u64)>,
    },

    /// `bpf_link_info.cgroup`.
    Cgroup {
        /// Cgroup ID (`cgroup.cgroup_id`).
        cgroup: Option<NonZeroU64>,

        /// Attach type (`cgroup.attach_type`).
        kind: Option<AttachType>,
    },

    /// `bpf_link_info.iter`.
    Iter {
        /// Iterator target name bytes (`iter.target_name`).
        objects: Vec<u8>,

        /// Decoded union scope.
        scope: RawIterScope,
    },

    /// `bpf_link_info.netns`.
    Netns {
        /// Network namespace inode (`netns.netns_ino`).
        inode: u32,

        /// Attach type (`netns.attach_type`).
        kind: Option<AttachType>,
    },

    /// `bpf_link_info.xdp`.
    Xdp {
        /// Interface index (`xdp.ifindex`).
        interface: Option<NonZeroU32>,
    },

    /// `bpf_link_info.perf_event`.
    PerfEvent(RawPerfEvent),

    /// `bpf_link_info.kprobe_multi`.
    KProbeMulti {
        /// Whether `BPF_F_KPROBE_MULTI_RETURN` is set (`kprobe_multi.flags`).
        returns: bool,

        /// Missed-hit count (`kprobe_multi.missed`).
        missed: u64,

        /// Pairs of `(address, cookie)`.
        functions: Vec<(u64, u64)>,
    },

    /// `bpf_link_info.uprobe_multi`.
    UProbeMulti {
        /// File path bytes (`uprobe_multi.path`).
        file: Vec<u8>,

        /// Whether `BPF_F_UPROBE_MULTI_RETURN` is set (`uprobe_multi.flags`).
        returns: bool,

        /// Process ID filter (`uprobe_multi.pid`).
        process: Option<NonZeroU32>,

        /// Triples of `(offset, ref_ctr_offset, cookie)`.
        probes: Vec<(u64, u64, u64)>,
    },

    /// `bpf_link_info.struct_ops`.
    StructOps {
        /// Backing map ID (`struct_ops.map_id`).
        map: u32,

        /// Cgroup ID (`struct_ops.cgroup_id`).
        cgroup: Option<NonZeroU64>,
    },

    /// `bpf_link_info.netfilter`.
    Netfilter {
        /// Protocol family (`netfilter.pf`).
        pf: u32,

        /// Hook number (`netfilter.hooknum`).
        hooknum: u32,

        /// Hook priority (`netfilter.priority`).
        priority: i32,

        /// Hook flags (`netfilter.flags`).
        flags: u32,
    },

    /// `bpf_link_info.tcx`.
    Tcx {
        /// Interface index (`tcx.ifindex`).
        interface: Option<NonZeroU32>,

        /// Attach type (`tcx.attach_type`).
        kind: Option<AttachType>,
    },

    /// `bpf_link_info.netkit`.
    Netkit {
        /// Interface index (`netkit.ifindex`).
        interface: Option<NonZeroU32>,

        /// Attach type (`netkit.attach_type`).
        kind: Option<AttachType>,
    },

    /// `bpf_link_info.sock_map`.
    SockMap {
        /// Backing map ID (`sock_map.map_id`).
        map: u32,

        /// Attach type (`sock_map.attach_type`).
        kind: Option<AttachType>,
    },

    /// Unrecognized `bpf_link_info.type`.
    Unknown,
}

/// Decoded `struct bpf_link_info`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RawLinkInfo {
    /// Kernel link ID (`id`).
    pub id: u32,

    /// Attached program ID (`prog_id`).
    pub program: Option<NonZeroU32>,

    /// Recognized link kind (`type`).
    pub kind: Option<LinkType>,

    /// Variant-specific attachment fields.
    pub detail: RawLinkDetail,
}

fn decode_iter_scope(data: &Buffer<LINK>, name: &[u8]) -> RawIterScope {
    match name {
        b"bpf_map_elem" | b"bpf_sk_storage_map" | b"sockmap" => {
            RawIterScope::Map(data.word(28)) // iter.map.map_id
        }
        b"cgroup" => RawIterScope::Cgroup {
            cgroup: data.wide(32), // iter.cgroup.cgroup_id
            order: data.word(40),  // iter.cgroup.order
        },
        b"task" | b"task_file" | b"task_vma" => {
            let tid = NonZeroU32::new(data.word(32)); // iter.task.tid
            let pid = NonZeroU32::new(data.word(36)); // iter.task.pid
            match (tid, pid) {
                (Some(thread), _) => RawIterScope::Thread(thread),
                (None, Some(process)) => RawIterScope::Process(process),
                (None, None) => RawIterScope::All,
            }
        }
        _ => RawIterScope::All,
    }
}

fn decode_traced_functions(words: &[Vec<u64>; 3]) -> Vec<(u32, u64, u64)> {
    let [ids, addresses, cookies] = words;
    let ids = ids.iter().flat_map(|pair| {
        let bytes = pair.to_ne_bytes();
        let half = |at: usize| [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]];
        [half(0), half(4)].map(u32::from_ne_bytes)
    });
    ids.zip(addresses.iter().zip(cookies))
        .map(|(function, (&address, &cookie))| (function, address, cookie))
        .collect()
}

fn decode_perf_event(answer: LinkAnswer) -> RawPerfEvent {
    let data = answer.data;
    let kind = data.word(16); // perf_event.type
    match kind {
        1 | 2 => RawPerfEvent::UProbe {
            file: answer.name,
            offset: data.word(36).into(), // perf_event.uprobe.offset
            cookie: data.wide(40),        // perf_event.uprobe.cookie
            counter: data.wide(48),       // perf_event.uprobe.ref_ctr_offset
            returns: kind == 2,
        },
        3 | 4 => RawPerfEvent::KProbe {
            function: answer.name,
            offset: data.word(36).into(), // perf_event.kprobe.offset
            address: data.wide(40),       // perf_event.kprobe.addr
            missed: data.wide(48),        // perf_event.kprobe.missed
            cookie: data.wide(56),        // perf_event.kprobe.cookie
            returns: kind == 4,
        },
        5 => RawPerfEvent::TracePoint {
            name: answer.name,
            cookie: data.wide(40), // perf_event.tracepoint.cookie
        },
        6 => RawPerfEvent::Event {
            config: data.wide(24), // perf_event.event.config
            kind: data.word(32),   // perf_event.event.type
            cookie: data.wide(40), // perf_event.event.cookie
        },
        _ => RawPerfEvent::Unknown,
    }
}

/// Decode `struct bpf_link_info` from a [`LinkAnswer`].
pub(crate) fn link_info(answer: LinkAnswer) -> RawLinkInfo {
    let data = &answer.data;
    let kind = LinkType::from_number(data.word(0)); // type
    let id = data.word(4); // id
    let program = NonZeroU32::new(data.word(8)); // prog_id
    let hook = |at| AttachType::from_number(data.word(at));
    let interface = NonZeroU32::new(data.word(16)); // xdp/tcx/netkit.ifindex
    let detail = match kind {
        Some(LinkType::RawTracePoint) => RawLinkDetail::RawTracePoint {
            cookie: data.wide(32), // raw_tracepoint.cookie
            name: answer.name,
        },
        Some(LinkType::Tracing) => RawLinkDetail::Tracing {
            // Linux gives a replacement number 0, which is a cgroup hook.
            kind: hook(16).filter(|kind| kind.number() != 0), // tracing.attach_type
            object: data.word(20),                            // tracing.target_obj_id
            function: data.word(24),                          // tracing.target_btf_id
            cookie: data.wide(32),                            // tracing.cookie
        },
        Some(LinkType::TracingMulti) => RawLinkDetail::TracingMulti {
            kind: hook(16),       // tracing_multi.attach_type
            types: data.word(24), // tracing_multi.target_obj_id
            functions: decode_traced_functions(&answer.words),
        },
        Some(LinkType::Cgroup) => RawLinkDetail::Cgroup {
            cgroup: NonZeroU64::new(data.wide(16)), // cgroup.cgroup_id
            kind: hook(24),                         // cgroup.attach_type
        },
        Some(LinkType::Iter) => RawLinkDetail::Iter {
            scope: decode_iter_scope(data, &answer.name),
            objects: answer.name,
        },
        Some(LinkType::Netns) => RawLinkDetail::Netns {
            inode: data.word(16), // netns.netns_ino
            kind: hook(20),       // netns.attach_type
        },
        Some(LinkType::Xdp) => RawLinkDetail::Xdp { interface },
        Some(LinkType::PerfEvent) => RawLinkDetail::PerfEvent(decode_perf_event(answer)),
        Some(LinkType::KProbeMulti) => RawLinkDetail::KProbeMulti {
            returns: data.word(28) & 1 != 0, // kprobe_multi.flags
            missed: data.wide(32),           // kprobe_multi.missed
            functions: answer.words[0]
                .iter()
                .zip(&answer.words[1])
                .map(|(&address, &cookie)| (address, cookie))
                .collect(),
        },
        Some(LinkType::UProbeMulti) => RawLinkDetail::UProbeMulti {
            returns: data.word(56) & 1 != 0,         // uprobe_multi.flags
            process: NonZeroU32::new(data.word(60)), // uprobe_multi.pid
            probes: answer.words[0]
                .iter()
                .zip(answer.words[1].iter().zip(&answer.words[2]))
                .map(|(&offset, (&counter, &cookie))| (offset, counter, cookie))
                .collect(),
            file: answer.name,
        },
        Some(LinkType::StructOps) => RawLinkDetail::StructOps {
            map: data.word(16),                     // struct_ops.map_id
            cgroup: NonZeroU64::new(data.wide(24)), // struct_ops.cgroup_id
        },
        Some(LinkType::Netfilter) => RawLinkDetail::Netfilter {
            pf: data.word(16),                                         // netfilter.pf
            hooknum: data.word(20),                                    // netfilter.hooknum
            priority: i32::from_ne_bytes(data.word(24).to_ne_bytes()), // netfilter.priority
            flags: data.word(28),                                      // netfilter.flags
        },
        Some(LinkType::Tcx) => RawLinkDetail::Tcx {
            interface,
            kind: hook(20), // tcx.attach_type
        },
        Some(LinkType::Netkit) => RawLinkDetail::Netkit {
            interface,
            kind: hook(20), // netkit.attach_type
        },
        Some(LinkType::SockMap) => RawLinkDetail::SockMap {
            map: data.word(16), // sock_map.map_id
            kind: hook(20),     // sock_map.attach_type
        },
        None => RawLinkDetail::Unknown,
    };
    RawLinkInfo {
        id,
        program,
        kind,
        detail,
    }
}
