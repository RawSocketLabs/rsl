//! Numbers of the Linux BPF interface, with the names the kernel gives them.
//!
//! The lists follow `linux/bpf.h` of Linux 7.3. The guest suite compares them
//! with the type information of its kernel. A kernel can lack an entry that
//! is newer than itself or left out of its configuration.

/// One numbered list and the kernel's names for its entries.
macro_rules! numbers {
    ($(#[$doc:meta])* $list:ident { $($name:ident = $value:literal $kernel:ident,)* }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        #[non_exhaustive]
        #[repr(u32)]
        pub enum $list {
            $(
                #[doc = concat!("`", stringify!($kernel), "`.")]
                $name = $value,
            )*
        }

        impl $list {
            /// Every entry, in the order of its number.
            pub const ALL: &'static [Self] = &[$(Self::$name),*];

            /// The entry with this number, if this list has it.
            #[must_use]
            pub const fn from_number(number: u32) -> Option<Self> {
                match number {
                    $($value => Some(Self::$name),)*
                    _ => None,
                }
            }

            /// The kernel's own number.
            #[must_use]
            pub const fn number(self) -> u32 {
                self as u32
            }

            /// The kernel's own name.
            #[must_use]
            pub const fn kernel_name(self) -> &'static str {
                match self {
                    $(Self::$name => stringify!($kernel),)*
                }
            }
        }
    };
}

numbers! {
    /// Kinds of program, `enum bpf_prog_type`.
    ProgramType {
        SocketFilter = 1 BPF_PROG_TYPE_SOCKET_FILTER,
        KProbe = 2 BPF_PROG_TYPE_KPROBE,
        SchedCls = 3 BPF_PROG_TYPE_SCHED_CLS,
        SchedAct = 4 BPF_PROG_TYPE_SCHED_ACT,
        TracePoint = 5 BPF_PROG_TYPE_TRACEPOINT,
        Xdp = 6 BPF_PROG_TYPE_XDP,
        PerfEvent = 7 BPF_PROG_TYPE_PERF_EVENT,
        CgroupSkb = 8 BPF_PROG_TYPE_CGROUP_SKB,
        CgroupSock = 9 BPF_PROG_TYPE_CGROUP_SOCK,
        LwtIn = 10 BPF_PROG_TYPE_LWT_IN,
        LwtOut = 11 BPF_PROG_TYPE_LWT_OUT,
        LwtXmit = 12 BPF_PROG_TYPE_LWT_XMIT,
        SockOps = 13 BPF_PROG_TYPE_SOCK_OPS,
        SkSkb = 14 BPF_PROG_TYPE_SK_SKB,
        CgroupDevice = 15 BPF_PROG_TYPE_CGROUP_DEVICE,
        SkMsg = 16 BPF_PROG_TYPE_SK_MSG,
        RawTracePoint = 17 BPF_PROG_TYPE_RAW_TRACEPOINT,
        CgroupSockAddr = 18 BPF_PROG_TYPE_CGROUP_SOCK_ADDR,
        LwtSeg6local = 19 BPF_PROG_TYPE_LWT_SEG6LOCAL,
        LircMode2 = 20 BPF_PROG_TYPE_LIRC_MODE2,
        SkReusePort = 21 BPF_PROG_TYPE_SK_REUSEPORT,
        FlowDissector = 22 BPF_PROG_TYPE_FLOW_DISSECTOR,
        CgroupSysctl = 23 BPF_PROG_TYPE_CGROUP_SYSCTL,
        RawTracePointWritable = 24 BPF_PROG_TYPE_RAW_TRACEPOINT_WRITABLE,
        CgroupSockOpt = 25 BPF_PROG_TYPE_CGROUP_SOCKOPT,
        Tracing = 26 BPF_PROG_TYPE_TRACING,
        StructOps = 27 BPF_PROG_TYPE_STRUCT_OPS,
        Ext = 28 BPF_PROG_TYPE_EXT,
        Lsm = 29 BPF_PROG_TYPE_LSM,
        SkLookup = 30 BPF_PROG_TYPE_SK_LOOKUP,
        Syscall = 31 BPF_PROG_TYPE_SYSCALL,
        Netfilter = 32 BPF_PROG_TYPE_NETFILTER,
    }
}

numbers! {
    /// Attachment points that share a program type, `enum bpf_attach_type`.
    AttachType {
        CgroupInetIngress = 0 BPF_CGROUP_INET_INGRESS,
        CgroupInetEgress = 1 BPF_CGROUP_INET_EGRESS,
        CgroupInetSockCreate = 2 BPF_CGROUP_INET_SOCK_CREATE,
        CgroupSockOps = 3 BPF_CGROUP_SOCK_OPS,
        SkSkbStreamParser = 4 BPF_SK_SKB_STREAM_PARSER,
        SkSkbStreamVerdict = 5 BPF_SK_SKB_STREAM_VERDICT,
        CgroupDevice = 6 BPF_CGROUP_DEVICE,
        SkMsgVerdict = 7 BPF_SK_MSG_VERDICT,
        CgroupInet4Bind = 8 BPF_CGROUP_INET4_BIND,
        CgroupInet6Bind = 9 BPF_CGROUP_INET6_BIND,
        CgroupInet4Connect = 10 BPF_CGROUP_INET4_CONNECT,
        CgroupInet6Connect = 11 BPF_CGROUP_INET6_CONNECT,
        CgroupInet4PostBind = 12 BPF_CGROUP_INET4_POST_BIND,
        CgroupInet6PostBind = 13 BPF_CGROUP_INET6_POST_BIND,
        CgroupUdp4SendMsg = 14 BPF_CGROUP_UDP4_SENDMSG,
        CgroupUdp6SendMsg = 15 BPF_CGROUP_UDP6_SENDMSG,
        LircMode2 = 16 BPF_LIRC_MODE2,
        FlowDissector = 17 BPF_FLOW_DISSECTOR,
        CgroupSysctl = 18 BPF_CGROUP_SYSCTL,
        CgroupUdp4RecvMsg = 19 BPF_CGROUP_UDP4_RECVMSG,
        CgroupUdp6RecvMsg = 20 BPF_CGROUP_UDP6_RECVMSG,
        CgroupGetSockOpt = 21 BPF_CGROUP_GETSOCKOPT,
        CgroupSetSockOpt = 22 BPF_CGROUP_SETSOCKOPT,
        RawTp = 23 BPF_TRACE_RAW_TP,
        FEntry = 24 BPF_TRACE_FENTRY,
        FExit = 25 BPF_TRACE_FEXIT,
        ModifyReturn = 26 BPF_MODIFY_RETURN,
        LsmMac = 27 BPF_LSM_MAC,
        Iter = 28 BPF_TRACE_ITER,
        CgroupInet4GetPeerName = 29 BPF_CGROUP_INET4_GETPEERNAME,
        CgroupInet6GetPeerName = 30 BPF_CGROUP_INET6_GETPEERNAME,
        CgroupInet4GetSockName = 31 BPF_CGROUP_INET4_GETSOCKNAME,
        CgroupInet6GetSockName = 32 BPF_CGROUP_INET6_GETSOCKNAME,
        XdpDevMap = 33 BPF_XDP_DEVMAP,
        CgroupInetSockRelease = 34 BPF_CGROUP_INET_SOCK_RELEASE,
        XdpCpuMap = 35 BPF_XDP_CPUMAP,
        SkLookup = 36 BPF_SK_LOOKUP,
        Xdp = 37 BPF_XDP,
        SkSkbVerdict = 38 BPF_SK_SKB_VERDICT,
        SkReusePortSelect = 39 BPF_SK_REUSEPORT_SELECT,
        SkReusePortSelectOrMigrate = 40 BPF_SK_REUSEPORT_SELECT_OR_MIGRATE,
        PerfEvent = 41 BPF_PERF_EVENT,
        KProbeMulti = 42 BPF_TRACE_KPROBE_MULTI,
        LsmCgroup = 43 BPF_LSM_CGROUP,
        StructOps = 44 BPF_STRUCT_OPS,
        Netfilter = 45 BPF_NETFILTER,
        TcxIngress = 46 BPF_TCX_INGRESS,
        TcxEgress = 47 BPF_TCX_EGRESS,
        UProbeMulti = 48 BPF_TRACE_UPROBE_MULTI,
        CgroupUnixConnect = 49 BPF_CGROUP_UNIX_CONNECT,
        CgroupUnixSendMsg = 50 BPF_CGROUP_UNIX_SENDMSG,
        CgroupUnixRecvMsg = 51 BPF_CGROUP_UNIX_RECVMSG,
        CgroupUnixGetPeerName = 52 BPF_CGROUP_UNIX_GETPEERNAME,
        CgroupUnixGetSockName = 53 BPF_CGROUP_UNIX_GETSOCKNAME,
        NetkitPrimary = 54 BPF_NETKIT_PRIMARY,
        NetkitPeer = 55 BPF_NETKIT_PEER,
        KProbeSession = 56 BPF_TRACE_KPROBE_SESSION,
        UProbeSession = 57 BPF_TRACE_UPROBE_SESSION,
        FSession = 58 BPF_TRACE_FSESSION,
        FEntryMulti = 59 BPF_TRACE_FENTRY_MULTI,
        FExitMulti = 60 BPF_TRACE_FEXIT_MULTI,
        FSessionMulti = 61 BPF_TRACE_FSESSION_MULTI,
    }
}

numbers! {
    /// Kinds of map, `enum bpf_map_type`. Linux has deprecated
    /// `AttachedStorage` and `PerCpuAttachedStorage` in favor of `CgrpStorage`.
    MapType {
        Hash = 1 BPF_MAP_TYPE_HASH,
        Array = 2 BPF_MAP_TYPE_ARRAY,
        ProgArray = 3 BPF_MAP_TYPE_PROG_ARRAY,
        PerfEventArray = 4 BPF_MAP_TYPE_PERF_EVENT_ARRAY,
        PerCpuHash = 5 BPF_MAP_TYPE_PERCPU_HASH,
        PerCpuArray = 6 BPF_MAP_TYPE_PERCPU_ARRAY,
        StackTrace = 7 BPF_MAP_TYPE_STACK_TRACE,
        CgroupArray = 8 BPF_MAP_TYPE_CGROUP_ARRAY,
        LruHash = 9 BPF_MAP_TYPE_LRU_HASH,
        LruPerCpuHash = 10 BPF_MAP_TYPE_LRU_PERCPU_HASH,
        LpmTrie = 11 BPF_MAP_TYPE_LPM_TRIE,
        ArrayOfMaps = 12 BPF_MAP_TYPE_ARRAY_OF_MAPS,
        HashOfMaps = 13 BPF_MAP_TYPE_HASH_OF_MAPS,
        DevMap = 14 BPF_MAP_TYPE_DEVMAP,
        SockMap = 15 BPF_MAP_TYPE_SOCKMAP,
        CpuMap = 16 BPF_MAP_TYPE_CPUMAP,
        XskMap = 17 BPF_MAP_TYPE_XSKMAP,
        SockHash = 18 BPF_MAP_TYPE_SOCKHASH,
        AttachedStorage = 19 BPF_MAP_TYPE_CGROUP_STORAGE,
        ReusePortSockarray = 20 BPF_MAP_TYPE_REUSEPORT_SOCKARRAY,
        PerCpuAttachedStorage = 21 BPF_MAP_TYPE_PERCPU_CGROUP_STORAGE,
        Queue = 22 BPF_MAP_TYPE_QUEUE,
        Stack = 23 BPF_MAP_TYPE_STACK,
        SkStorage = 24 BPF_MAP_TYPE_SK_STORAGE,
        DevMapHash = 25 BPF_MAP_TYPE_DEVMAP_HASH,
        StructOps = 26 BPF_MAP_TYPE_STRUCT_OPS,
        RingBuf = 27 BPF_MAP_TYPE_RINGBUF,
        InodeStorage = 28 BPF_MAP_TYPE_INODE_STORAGE,
        TaskStorage = 29 BPF_MAP_TYPE_TASK_STORAGE,
        BloomFilter = 30 BPF_MAP_TYPE_BLOOM_FILTER,
        UserRingBuf = 31 BPF_MAP_TYPE_USER_RINGBUF,
        CgrpStorage = 32 BPF_MAP_TYPE_CGRP_STORAGE,
        Arena = 33 BPF_MAP_TYPE_ARENA,
        InsnArray = 34 BPF_MAP_TYPE_INSN_ARRAY,
        ResizableHash = 35 BPF_MAP_TYPE_RHASH,
    }
}

numbers! {
    /// Kinds of attachment that a file descriptor holds, `enum bpf_link_type`.
    LinkType {
        RawTracePoint = 1 BPF_LINK_TYPE_RAW_TRACEPOINT,
        Tracing = 2 BPF_LINK_TYPE_TRACING,
        Cgroup = 3 BPF_LINK_TYPE_CGROUP,
        Iter = 4 BPF_LINK_TYPE_ITER,
        Netns = 5 BPF_LINK_TYPE_NETNS,
        Xdp = 6 BPF_LINK_TYPE_XDP,
        PerfEvent = 7 BPF_LINK_TYPE_PERF_EVENT,
        KProbeMulti = 8 BPF_LINK_TYPE_KPROBE_MULTI,
        StructOps = 9 BPF_LINK_TYPE_STRUCT_OPS,
        Netfilter = 10 BPF_LINK_TYPE_NETFILTER,
        Tcx = 11 BPF_LINK_TYPE_TCX,
        UProbeMulti = 12 BPF_LINK_TYPE_UPROBE_MULTI,
        Netkit = 13 BPF_LINK_TYPE_NETKIT,
        SockMap = 14 BPF_LINK_TYPE_SOCKMAP,
        TracingMulti = 15 BPF_LINK_TYPE_TRACING_MULTI,
    }
}

numbers! {
    /// Operations of the `bpf` system call, `enum bpf_cmd`.
    Command {
        MapCreate = 0 BPF_MAP_CREATE,
        MapLookupElem = 1 BPF_MAP_LOOKUP_ELEM,
        MapUpdateElem = 2 BPF_MAP_UPDATE_ELEM,
        MapDeleteElem = 3 BPF_MAP_DELETE_ELEM,
        MapGetNextKey = 4 BPF_MAP_GET_NEXT_KEY,
        ProgLoad = 5 BPF_PROG_LOAD,
        ObjPin = 6 BPF_OBJ_PIN,
        ObjGet = 7 BPF_OBJ_GET,
        ProgAttach = 8 BPF_PROG_ATTACH,
        ProgDetach = 9 BPF_PROG_DETACH,
        ProgTestRun = 10 BPF_PROG_TEST_RUN,
        ProgGetNextId = 11 BPF_PROG_GET_NEXT_ID,
        MapGetNextId = 12 BPF_MAP_GET_NEXT_ID,
        ProgGetFdById = 13 BPF_PROG_GET_FD_BY_ID,
        MapGetFdById = 14 BPF_MAP_GET_FD_BY_ID,
        ObjGetInfoByFd = 15 BPF_OBJ_GET_INFO_BY_FD,
        ProgQuery = 16 BPF_PROG_QUERY,
        RawTracePointOpen = 17 BPF_RAW_TRACEPOINT_OPEN,
        BtfLoad = 18 BPF_BTF_LOAD,
        BtfGetFdById = 19 BPF_BTF_GET_FD_BY_ID,
        TaskFdQuery = 20 BPF_TASK_FD_QUERY,
        MapLookupAndDeleteElem = 21 BPF_MAP_LOOKUP_AND_DELETE_ELEM,
        MapFreeze = 22 BPF_MAP_FREEZE,
        BtfGetNextId = 23 BPF_BTF_GET_NEXT_ID,
        MapLookupBatch = 24 BPF_MAP_LOOKUP_BATCH,
        MapLookupAndDeleteBatch = 25 BPF_MAP_LOOKUP_AND_DELETE_BATCH,
        MapUpdateBatch = 26 BPF_MAP_UPDATE_BATCH,
        MapDeleteBatch = 27 BPF_MAP_DELETE_BATCH,
        LinkCreate = 28 BPF_LINK_CREATE,
        LinkUpdate = 29 BPF_LINK_UPDATE,
        LinkGetFdById = 30 BPF_LINK_GET_FD_BY_ID,
        LinkGetNextId = 31 BPF_LINK_GET_NEXT_ID,
        EnableStats = 32 BPF_ENABLE_STATS,
        IterCreate = 33 BPF_ITER_CREATE,
        LinkDetach = 34 BPF_LINK_DETACH,
        ProgBindMap = 35 BPF_PROG_BIND_MAP,
        TokenCreate = 36 BPF_TOKEN_CREATE,
        ProgStreamReadByFd = 37 BPF_PROG_STREAM_READ_BY_FD,
        ProgAssocStructOps = 38 BPF_PROG_ASSOC_STRUCT_OPS,
        ProgStreamOpen = 39 BPF_PROG_STREAM_OPEN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_round_trip_and_unknown_ones_are_refused() {
        for &kind in MapType::ALL {
            assert_eq!(MapType::from_number(kind.number()), Some(kind));
        }
        assert_eq!(MapType::from_number(0), None);
        assert_eq!(MapType::from_number(36), None);
        assert_eq!(ProgramType::from_number(0), None);
        assert_eq!(ProgramType::from_number(33), None);

        // Independent anchor checks against include/uapi/linux/bpf.h.
        for &(num, expected, name) in &[
            (1, ProgramType::SocketFilter, "BPF_PROG_TYPE_SOCKET_FILTER"),
            (6, ProgramType::Xdp, "BPF_PROG_TYPE_XDP"),
            (
                18,
                ProgramType::CgroupSockAddr,
                "BPF_PROG_TYPE_CGROUP_SOCK_ADDR",
            ),
            (26, ProgramType::Tracing, "BPF_PROG_TYPE_TRACING"),
            (32, ProgramType::Netfilter, "BPF_PROG_TYPE_NETFILTER"),
        ] {
            assert_eq!(ProgramType::from_number(num), Some(expected));
            assert_eq!(expected.kernel_name(), name);
        }
        for &(num, expected, name) in &[
            (0, AttachType::CgroupInetIngress, "BPF_CGROUP_INET_INGRESS"),
            (
                10,
                AttachType::CgroupInet4Connect,
                "BPF_CGROUP_INET4_CONNECT",
            ),
            (
                11,
                AttachType::CgroupInet6Connect,
                "BPF_CGROUP_INET6_CONNECT",
            ),
            (24, AttachType::FEntry, "BPF_TRACE_FENTRY"),
            (25, AttachType::FExit, "BPF_TRACE_FEXIT"),
            (46, AttachType::TcxIngress, "BPF_TCX_INGRESS"),
            (47, AttachType::TcxEgress, "BPF_TCX_EGRESS"),
            (61, AttachType::FSessionMulti, "BPF_TRACE_FSESSION_MULTI"),
        ] {
            assert_eq!(AttachType::from_number(num), Some(expected));
            assert_eq!(expected.kernel_name(), name);
        }
        for &(num, expected, name) in &[
            (1, MapType::Hash, "BPF_MAP_TYPE_HASH"),
            (2, MapType::Array, "BPF_MAP_TYPE_ARRAY"),
            (6, MapType::PerCpuArray, "BPF_MAP_TYPE_PERCPU_ARRAY"),
            (27, MapType::RingBuf, "BPF_MAP_TYPE_RINGBUF"),
            (31, MapType::UserRingBuf, "BPF_MAP_TYPE_USER_RINGBUF"),
            (33, MapType::Arena, "BPF_MAP_TYPE_ARENA"),
            (35, MapType::ResizableHash, "BPF_MAP_TYPE_RHASH"),
        ] {
            assert_eq!(MapType::from_number(num), Some(expected));
            assert_eq!(expected.kernel_name(), name);
        }
        for &(num, expected, name) in &[
            (0, Command::MapCreate, "BPF_MAP_CREATE"),
            (5, Command::ProgLoad, "BPF_PROG_LOAD"),
            (15, Command::ObjGetInfoByFd, "BPF_OBJ_GET_INFO_BY_FD"),
            (28, Command::LinkCreate, "BPF_LINK_CREATE"),
            (36, Command::TokenCreate, "BPF_TOKEN_CREATE"),
            (39, Command::ProgStreamOpen, "BPF_PROG_STREAM_OPEN"),
        ] {
            assert_eq!(Command::from_number(num), Some(expected));
            assert_eq!(expected.kernel_name(), name);
        }
        assert_eq!(LinkType::Tcx.number(), 11);
        assert_eq!(LinkType::Tcx.kernel_name(), "BPF_LINK_TYPE_TCX");
    }
}
