//! Attribute and derive macros behind `rsl-ebpf`. Use them through
//! `rsl_ebpf::producer` and `rsl_ebpf::Plain`, which re-export every macro.
//!
//! Each attribute turns one ordinary Rust item into the exported symbol
//! and ELF section the loader reads. The function body stays safe Rust:
//! only the generated entry around it handles the raw context pointer.
//! A function takes one hook attribute. Afterwards its name belongs to the
//! kernel's entry point, so put code shared by two programs in a function
//! without an attribute and call that from both.
//!
//! The expansion names the toolkit as `rsl_ebpf`. For a renamed
//! dependency add `extern crate your_name as rsl_ebpf;` to the crate root.
//! Through the `rsl` facade add `use rsl::ebpf as rsl_ebpf;` to the module.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;

mod entry;
mod export;
mod plain;
mod replace;
mod structure;
mod syscalls;
mod target;

use entry::{Family, family};
use target::Target;

fn finish(result: syn::Result<Tokens>) -> TokenStream {
    result.unwrap_or_else(syn::Error::into_compile_error).into()
}

/// Export a static as a BPF map.
///
/// ```ignore
/// #[map]
/// static STARTS: HashMap<u64, u64> = HashMap::new(1024);
/// ```
///
/// The static's name is the map's name in the object, so keep it unique
/// among the object's maps, globals and programs.
#[proc_macro_attribute]
pub fn map(arguments: TokenStream, item: TokenStream) -> TokenStream {
    finish(export::map(arguments.into(), item.into()))
}

/// Export a read-only value which the host sets before loading.
///
/// ```ignore
/// #[global]
/// static OWNER: ThreadFilter = ThreadFilter::disabled();
///
/// #[global]
/// static LIMIT: Global<u32> = Global::new(100);
/// ```
///
/// The initializer applies when the host sets nothing.
#[proc_macro_attribute]
pub fn global(arguments: TokenStream, item: TokenStream) -> TokenStream {
    finish(export::global(arguments.into(), item.into()))
}

/// Declare the entry attribute for one program family.
macro_rules! families {
    ($($(#[$doc:meta])* $name:ident => $family:ident($section:literal, $kind:literal) $(.$with:ident($($value:expr),*))*;)*) => {
        $(
            $(#[$doc])*
            #[proc_macro_attribute]
            pub fn $name(target: TokenStream, item: TokenStream) -> TokenStream {
                const FAMILY: Family =
                    $family(stringify!($name), $section, $kind)$(.$with($($value),*))*;
                finish(entry::expand(&FAMILY, target.into(), item.into()))
            }
        )*

        /// Every family, for tests of the table.
        #[cfg(test)]
        const FAMILIES: &[Family] =
            &[$($family(stringify!($name), $section, $kind)$(.$with($($value),*))*),*];
    };
}

families! {
    /// Run when a system call starts.
    ///
    /// ```ignore
    /// #[syscall_enter(execve)]
    /// fn enter(filename: UserPtr<u8>) {
    ///     let path = filename.read_text::<128>();
    /// }
    /// ```
    ///
    /// The parameters are the arguments of the call, matched by position. Take
    /// as many as you need, starting with the first. Each is an integer or a
    /// `UserPtr`, with the width of the C type, so an `int` is an `i32`. The
    /// types are not checked.
    ///
    /// On a kernel with 32 bits, each parameter is one register, but an
    /// argument of 64 bits, such as the offset of `pread64`, takes two. Such an
    /// argument and all after it are wrong there. Some processors also leave
    /// out a register before it.
    ///
    /// More parameters than the call has fail to compile. So does an argument in
    /// the wrong place under the name that the kernel uses. Your own names are not
    /// checked, and the manual can differ: the `pathname` of `openat(2)` is
    /// `filename` in the kernel. See the event's `format` file in tracefs. The list
    /// of calls describes x86-64. Kernels for arm64, riscv64 and `LoongArch` lack the older
    /// ones, such as `open`, and then the loader finds no such event. Some
    /// processors also pass the arguments of `clone` in another order.
    ///
    /// Use the name of the system call in `syscalls(2)`. An unknown name fails
    /// to compile. The macro translates the few calls that Linux traces under
    /// another name, such as `stat`. For a call missing from its list write a
    /// string, which is used as it is: `#[syscall_enter("brand_new")]`.
    ///
    /// A C library function can use a call with another name. For example,
    /// `pread` uses `pread64`, and `stat` can use `newfstatat`. Check with
    /// `strace` when an event never arrives.
    ///
    /// Linux skips 32-bit calls made by a program on a 64-bit kernel.
    syscall_enter => family("tracepoint/syscalls/sys_enter_", "TracePoint").names(Target::Syscall).long_slots(2, 6, 12).sleeps();

    /// Run when a system call returns. See [`macro@syscall_enter`] for its name.
    ///
    /// ```ignore
    /// #[syscall_exit(execve)]
    /// fn leave(result: i64) {}
    /// ```
    ///
    /// The one parameter is the result, a negative error number on failure.
    /// On powerpc64 and mips64 the number of an error can also be positive, which
    /// `producer::syscall_result` corrects.
    /// Calls that do not return, such as `exit_group`, never run it.
    syscall_exit => family("tracepoint/syscalls/sys_exit_", "TracePoint").names(Target::Syscall).long_slots(2, 1, 12).sleeps();

    /// Run at a formatted kernel tracepoint.
    ///
    /// ```ignore
    /// #[tracepoint(sched::sched_switch)]
    /// fn switch() {
    ///     let _ = SWITCHES.increment(0);
    /// }
    /// ```
    ///
    /// The target is `category::event`, as listed under
    /// `/sys/kernel/tracing/events`. Omit it when the host chooses the event.
    /// Take a `Context<TracePoint>` argument to read the record. For system
    /// calls prefer [`macro@syscall_enter`] and [`macro@syscall_exit`].
    tracepoint => family("tracepoint", "TracePoint").names(Target::Event).without("each event has its own fields. For a system call use syscall_enter or syscall_exit").sleeps();

    /// Run at a raw tracepoint, before the kernel formats a record.
    /// The optional target is an event name such as `sys_enter`. Parameters
    /// work as for [`macro@fentry`].
    raw_tp => family("raw_tp", "RawTracePoint").names(Target::Name).slots(0, 12).sleeps();

    /// Run at a raw tracepoint and change the buffer that it passes. Only a few
    /// events have one, such as `nbd_send_request`. Otherwise like
    /// [`macro@raw_tp`].
    raw_tp_writable => family("raw_tp.w", "RawTracePoint").names(Target::Name).slots(0, 12);

    /// Run at a raw tracepoint whose arguments the verifier knows from BTF.
    /// The optional target is an event name such as `sys_enter`. Parameters
    /// work as for [`macro@fentry`].
    tp_btf => family("tp_btf", "BtfTracePoint").names(Target::Name).slots(0, 12).sleeps();

    /// Run when a kernel function is entered, with its arguments.
    ///
    /// ```ignore
    /// #[fentry(do_sys_openat2)]
    /// fn open(dfd: i32, filename: UserPtr<u8>) {
    ///     let path = filename.read_text::<128>();
    /// }
    /// ```
    ///
    /// The parameters are the arguments of the function, matched by position.
    /// Take as many as you need, starting with the first. Each is an integer,
    /// a `UserPtr` or a `KernelPtr`. Give an integer the width of its C type, so
    /// an `int` is an `i32`. A wider type reads undefined upper bits. A struct
    /// passed by value takes one parameter for every eight bytes. Look the types
    /// up in the source of the kernel, because nothing compares them.
    ///
    /// Omit the name when the host chooses the function.
    fentry => family("fentry", "FEntry").names(Target::Name).slots(0, 12).sleeps();

    /// Run when a kernel function returns, with its arguments and result.
    /// The result is the parameter after the last argument, so take all of
    /// them. Give it the width of the function's result, usually `i32`.
    /// The optional target is the function's name, as for [`macro@fentry`].
    fexit => family("fexit", "FExit").names(Target::Name).slots(0, 13).sleeps();

    /// Decide the result of a kernel function instead of running it.
    ///
    /// ```ignore
    /// #[fmod_ret(security_file_open)]
    /// fn open(file: KernelPtr<u8>) -> i32 {
    ///     0
    /// }
    /// ```
    ///
    /// Zero runs the function as usual. Any other value skips it and becomes its
    /// result. Linux permits this for security hooks and for functions marked for
    /// error injection. Parameters work as for [`macro@fentry`].
    fmod_ret => family("fmod_ret", "ModifyReturn").names(Target::Name).slots(0, 13).returns("i32", "0 to run the function").sleeps();

    /// Run when a kernel function is entered and again when it returns. The
    /// result is the parameter after the last argument and is zero at the entry.
    /// Parameters work as for [`macro@fentry`].
    fsession => family("fsession", "FSession").names(Target::Name).slots(0, 13).sleeps();

    /// Run when any of several kernel functions are entered. The host passes the
    /// list, and the program must fit every function. The optional target selects
    /// one function. Otherwise like [`macro@fentry`].
    fentry_multi => family("fentry.multi", "FEntry").names(Target::Name).slots(0, 12).sleeps();

    /// Run when any of several kernel functions return. The host passes the
    /// list, and the program must fit every function. The optional target selects
    /// one function. Otherwise like [`macro@fexit`].
    fexit_multi => family("fexit.multi", "FExit").names(Target::Name).slots(0, 13).sleeps();

    /// Run when any of several kernel functions are entered and again when they return. The host passes the
    /// list, and the program must fit every function. The optional target selects
    /// one function. Otherwise like [`macro@fsession`].
    fsession_multi => family("fsession.multi", "FSession").names(Target::Name).slots(0, 13).sleeps();

    /// Take part in a security decision of the whole system.
    ///
    /// ```ignore
    /// #[lsm(file_open)]
    /// fn open(file: KernelPtr<u8>, previous: i32) -> i32 {
    ///     previous
    /// }
    /// ```
    ///
    /// The target is the name of a hook, as listed in `linux/lsm_hook_defs.h`.
    /// The parameters are its arguments and then the decision of the programs
    /// before this one. Return zero to allow and a negative error number to refuse.
    /// A program that returns nothing allows. Linux needs `bpf` in its `lsm=` list.
    lsm => family("lsm", "Lsm").names(Target::Name).slots(0, 13).can_return().sleeps();

    /// Take part in a security decision for the members of one cgroup. The target
    /// and the parameters are those of [`macro@lsm`]. Return a
    /// `Verdict<LsmCgroup>`.
    lsm_cgroup => family("lsm_cgroup", "LsmCgroup").names(Target::Name).slots(0, 13).decides("ctx.allow()");

    /// Run once for each kernel object of one kind, when a process reads the
    /// iterator as a file.
    ///
    /// ```ignore
    /// #[iter(task)]
    /// fn show(ctx: Context<Iterator>, task: KernelPtr<u8>) {}
    /// ```
    ///
    /// The target is the kind, such as `task`, `bpf_map` or `tcp`. The parameters
    /// are the fields of `struct bpf_iter__<kind>` after `meta`. Linux runs the
    /// program once more at the end, with a null object.
    iter => family("iter", "Iterator").names(Target::Name).padded_slots(1, 12).can_return().sleeps();

    /// Run when a kernel function is entered, with its registers.
    /// The optional target is the function's name, as for [`macro@fentry`].
    kprobe => family("kprobe", "KProbe").names(Target::Name).called();

    /// Run when a kernel function returns, with its registers.
    /// The optional target is the function's name, as for [`macro@fentry`].
    kretprobe => family("kretprobe", "KRetProbe").names(Target::Name).returned();

    /// Run when any of several kernel functions is entered, with one link for all.
    /// The host passes the list. The optional target selects one function.
    kprobe_multi => family("kprobe.multi", "KProbe").names(Target::Name).called();

    /// Run when any of several kernel functions returns, with one link for all.
    /// The host passes the list. The optional target selects one function.
    kretprobe_multi => family("kretprobe.multi", "KRetProbe").names(Target::Name).returned();

    /// Run when a kernel function is entered and again when it returns. The entry
    /// can return a `Verdict<KProbeSession>` to skip the return. Targets work as
    /// for [`macro@kprobe_multi`].
    kprobe_session => family("kprobe.session", "KProbeSession").names(Target::Name).both().can_return();

    /// Run when an application function is entered. The host selects the
    /// executable and function, so this attribute takes no target.
    uprobe => family("uprobe", "UProbe").called().sleeps();

    /// Run when an application function returns. The host selects the
    /// executable and function, so this attribute takes no target.
    uretprobe => family("uretprobe", "URetProbe").returned().sleeps();

    /// Run when any of several application functions is entered, with one link for
    /// all. The host selects them, so this attribute takes no target.
    uprobe_multi => family("uprobe.multi", "UProbe").called().sleeps();

    /// Run when any of several application functions returns, with one link for
    /// all. The host selects them, so this attribute takes no target.
    uretprobe_multi => family("uretprobe.multi", "URetProbe").returned().sleeps();

    /// Run when an application function is entered and again when it returns. The
    /// entry can return a `Verdict<UProbeSession>` to skip the return. The host
    /// selects the functions, so this attribute takes no target.
    uprobe_session => family("uprobe.session", "UProbeSession").both().can_return().sleeps();

    /// Run at an application's USDT marker. The host selects the marker,
    /// so this attribute takes no target.
    usdt => family("usdt", "Usdt").marked().sleeps();

    /// Run on a performance counter sample. The host selects the counter
    /// and rate, so this attribute takes no target.
    perf_event => family("perf_event", "PerfEvent").without("a sample has no arguments");

    /// Filter datagrams for one application socket.
    ///
    /// ```ignore
    /// #[socket]
    /// fn receive(ctx: Context<SocketFilter>) -> Verdict<SocketFilter> {
    ///     let _ = PACKETS.increment(0);
    ///     ctx.pass()
    /// }
    /// ```
    ///
    /// Every packet family returns a `Verdict` of its own family, because
    /// a zero result can discard the packet.
    socket => family("socket", "SocketFilter").without("it describes the packet").decides("ctx.pass()");

    /// Run on packets as an interface receives them. Return a `Verdict<Xdp>`.
    xdp => family("xdp", "Xdp").without("read the packet through it").decides("ctx.pass()").fragments();

    /// Run on packets that an XDP program redirected to a device, from the map
    /// entry that holds this program. Return a `Verdict<Xdp>`.
    xdp_devmap => family("xdp/devmap", "Xdp").without("read the packet through it").decides("ctx.pass()").fragments();

    /// Run on packets that an XDP program redirected to a CPU, from the map entry
    /// that holds this program. Return a `Verdict<Xdp>`.
    xdp_cpumap => family("xdp/cpumap", "Xdp").without("read the packet through it").decides("ctx.pass()").fragments();

    /// Run on packets entering an interface. Return a `Verdict<TcxIngress>`.
    tcx_ingress => family("tcx/ingress", "TcxIngress").without("read the packet through it").decides("ctx.pass()");

    /// Run on packets leaving an interface. Return a `Verdict<TcxEgress>`.
    tcx_egress => family("tcx/egress", "TcxEgress").without("read the packet through it").decides("ctx.pass()");

    /// Run on packets that the primary device of a netkit pair transmits. Return a
    /// `Verdict<Netkit>`.
    netkit_primary => family("netkit/primary", "Netkit").without("read the packet through it").decides("ctx.pass()");

    /// Run on packets that the peer device of a netkit pair transmits. Return a
    /// `Verdict<Netkit>`.
    netkit_peer => family("netkit/peer", "Netkit").without("read the packet through it").decides("ctx.pass()");

    /// Classify packets of a traffic control qdisc in direct-action mode. Return a
    /// `Verdict<Classifier>`. `program::Traffic` attaches it. Prefer [`macro@tcx_ingress`] and
    /// [`macro@tcx_egress`], which have links.
    tc => family("tc", "Classifier").without("read the packet through it").decides("ctx.pass()");

    /// Run as a traffic control action. Return a `Verdict<Action>`.
    /// `program::Traffic` attaches it.
    tc_action => family("action", "Action").without("read the packet through it").decides("ctx.pass()");

    /// Run at a netfilter hook that the host selects. The parameters are the
    /// hook's `struct nf_hook_state` and the packet's `struct sk_buff`, both as a
    /// `KernelPtr`. Return a `Verdict<Netfilter>`.
    netfilter => family("netfilter", "Netfilter").long_slots(0, 2, 0).decides("ctx.pass()");

    /// Run on packets that arrive through a route. Return a `Verdict<RouteReceive>`.
    /// `program::Route` attaches it.
    lwt_in => family("lwt_in", "RouteReceive").without("read the packet through it").decides("ctx.pass()");

    /// Run on packets that leave through a route. Return a `Verdict<Route>`.
    /// `program::Route` attaches it.
    lwt_out => family("lwt_out", "Route").without("read the packet through it").decides("ctx.pass()");

    /// Run on packets that a route is about to transmit. Return a
    /// `Verdict<RouteTransmit>`. `program::Route` attaches it.
    lwt_xmit => family("lwt_xmit", "RouteTransmit").without("read the packet through it").decides("ctx.pass()");

    /// Run as the action of an IPv6 segment routing endpoint. Return a
    /// `Verdict<Route>`. `program::Route` attaches it.
    lwt_seg6local => family("lwt_seg6local", "Route").without("read the packet through it").decides("ctx.pass()");

    /// Run on packets delivered to a cgroup's sockets. Return a `Verdict<CgroupIngress>`.
    cgroup_ingress => family("cgroup_skb/ingress", "CgroupIngress").without("read the packet through it").decides("ctx.pass()");

    /// Run on packets sent by a cgroup's sockets. Return a `Verdict<CgroupEgress>`.
    cgroup_egress => family("cgroup_skb/egress", "CgroupEgress").without("read the packet through it").decides("ctx.pass()");

    /// Choose the socket for a packet in a group that shares a port with
    /// `SO_REUSEPORT`. Return a `Verdict<ReusePort>`. Take the socket from a
    /// `ReusePortSockets` map with `select`.
    sk_reuseport => family("sk_reuseport", "ReusePort").without("read the packet through it").decides("ctx.pass()");

    /// Like [`macro@sk_reuseport`], and also choose a new listener for the
    /// connections of one that closes.
    sk_reuseport_migrate => family("sk_reuseport/migrate", "ReusePort").without("read the packet through it").decides("ctx.pass()");

    /// Find the end of the next message in a TCP stream. Return its length, zero to
    /// wait for more data or a negative error number.
    sk_skb_stream_parser => family("sk_skb/stream_parser", "StreamParser").without("read the packet through it").returns("i32", "the length of the message");

    /// Decide on each message that [`macro@sk_skb_stream_parser`] found. Return a
    /// `Verdict<SocketReceive>`.
    sk_skb_stream_verdict => family("sk_skb/stream_verdict", "SocketReceive").without("read the packet through it").decides("ctx.pass()");

    /// Decide on data that a socket receives, without a parser. Return a
    /// `Verdict<SocketReceive>`. `redirect` of a `SocketMap` or `SocketHash` sends
    /// it to another socket.
    sk_skb_verdict => family("sk_skb/verdict", "SocketReceive").without("read the packet through it").decides("ctx.pass()");

    /// Decide on data that a socket sends. Return a `Verdict<SocketSend>`.
    /// `redirect` of a `SocketMap` or `SocketHash` sends it to another socket.
    sk_msg => family("sk_msg", "SocketSend").without("read the packet through it").decides("ctx.pass()");

    /// Choose the socket for a new connection or datagram in a network namespace.
    /// Return a `Verdict<SocketLookup>`. Take the socket from a `SocketMap` or
    /// `SocketHash` with `select`, or find one and `assign` it.
    sk_lookup => family("sk_lookup", "SocketLookup").without("read the packet through it").decides("ctx.pass()");

    /// Parse packet headers for a network namespace. Store the result through
    /// `ctx.keys()` and return a `Verdict<FlowDissector>`.
    flow_dissector => family("flow_dissector", "FlowDissector").without("read the packet through it").decides("ctx.pass()");

    /// Run when a process in a cgroup creates an IP socket. Return a
    /// `Verdict<CgroupSock>`.
    cgroup_sock_create => family("cgroup/sock_create", "CgroupSock").without("read the call through it").decides("ctx.allow()");

    /// Run when an IP socket of a cgroup is released. Return a
    /// `Verdict<CgroupSock>`.
    cgroup_sock_release => family("cgroup/sock_release", "CgroupSock").without("read the call through it").decides("ctx.allow()");

    /// Run after a process in a cgroup bound an IPv4 socket. Return a
    /// `Verdict<CgroupSock>`.
    cgroup_post_bind4 => family("cgroup/post_bind4", "CgroupSock").without("read the call through it").decides("ctx.allow()");

    /// Run after a process in a cgroup bound an IPv6 socket. Return a
    /// `Verdict<CgroupSock>`.
    cgroup_post_bind6 => family("cgroup/post_bind6", "CgroupSock").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup binds an IPv4 socket. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_bind4 => family("cgroup/bind4", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup binds an IPv6 socket. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_bind6 => family("cgroup/bind6", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup connects an IPv4 socket. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_connect4 => family("cgroup/connect4", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup connects an IPv6 socket. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_connect6 => family("cgroup/connect6", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup connects a Unix socket. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_connect_unix => family("cgroup/connect_unix", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup sends an IPv4 datagram to an address. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_sendmsg4 => family("cgroup/sendmsg4", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup sends an IPv6 datagram to an address. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_sendmsg6 => family("cgroup/sendmsg6", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup sends a Unix datagram to an address. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_sendmsg_unix => family("cgroup/sendmsg_unix", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup asks who sent an IPv4 datagram. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_recvmsg4 => family("cgroup/recvmsg4", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup asks who sent an IPv6 datagram. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_recvmsg6 => family("cgroup/recvmsg6", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup asks who sent a Unix datagram. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_recvmsg_unix => family("cgroup/recvmsg_unix", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup asks for the other address of an IPv4 socket. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_getpeername4 => family("cgroup/getpeername4", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup asks for the other address of an IPv6 socket. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_getpeername6 => family("cgroup/getpeername6", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup asks for the other address of a Unix socket. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_getpeername_unix => family("cgroup/getpeername_unix", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup asks for the own address of an IPv4 socket. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_getsockname4 => family("cgroup/getsockname4", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup asks for the own address of an IPv6 socket. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_getsockname6 => family("cgroup/getsockname6", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup asks for the own address of a Unix socket. Return a
    /// `Verdict<CgroupSockAddr>`.
    cgroup_getsockname_unix => family("cgroup/getsockname_unix", "CgroupSockAddr").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup reads a socket option. Return a
    /// `Verdict<CgroupSockOpt>`.
    cgroup_getsockopt => family("cgroup/getsockopt", "CgroupSockOpt").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup sets a socket option. Return a
    /// `Verdict<CgroupSockOpt>`.
    cgroup_setsockopt => family("cgroup/setsockopt", "CgroupSockOpt").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup reads or writes a file under `/proc/sys`. Return a
    /// `Verdict<CgroupSysctl>`.
    cgroup_sysctl => family("cgroup/sysctl", "CgroupSysctl").without("read the call through it").decides("ctx.allow()");

    /// Run when a process in a cgroup opens or creates a device node. Return a
    /// `Verdict<CgroupDevice>`.
    cgroup_dev => family("cgroup/dev", "CgroupDevice").without("read the call through it").decides("ctx.allow()");

    /// Run on events of the TCP connections in a cgroup. Answer an event that asks
    /// for a value with `ctx.reply(…)`.
    sockops => family("sockops", "SockOps").without("read the event through it");

    /// Run on each pulse and space that an infrared receiver measures.
    lirc_mode2 => family("lirc_mode2", "Infrared").without("read the sample through it");

    /// Run when a process asks for it, not on an event. The program can sleep, and
    /// can return an `i32` for the host. For an event at a system call see
    /// [`macro@syscall_enter`].
    syscall => family("syscall", "Syscall").without("read its input through it").can_return();

    /// Let the kernel call Rust functions through one of its structures, for
    /// example as a TCP congestion algorithm or a CPU scheduler.
    ///
    /// Mark the functions, and then a static that names the kernel's structure
    /// and its members:
    ///
    /// ```ignore
    /// #[struct_ops]
    /// fn threshold(sk: KernelPtr<u8>) -> u32 {
    ///     (sk.load(field!(tcp_sock.snd_cwnd: u32)) / 2).max(2)
    /// }
    ///
    /// #[struct_ops]
    /// static HALVE: tcp_congestion_ops = tcp_congestion_ops {
    ///     ssthresh: threshold,
    ///     name: "halve",
    /// };
    /// ```
    ///
    /// A member is a function with this attribute, a string literal, or a constant
    /// expression with an integer or `bool`. A path counts as a function if its
    /// name has a small letter. All other members are zero. Several statics can
    /// share a function if they use it for the same member.
    ///
    /// The parameters are the arguments of the kernel's prototype, matched by
    /// position. The function returns nothing, an integer, a `bool` or a
    /// `KernelPtr`. Only the verifier knows the prototype, so a wrong type is not a
    /// compile error. A function that waits needs `#[struct_ops(sleepable)]`.
    ///
    /// The host registers the static by its name.
    struct_ops => family("struct_ops", "StructOps").slots(0, 12).can_return().sleeps().fills_structures();
}

/// Let other programs replace this function while its own program runs, with
/// [`macro@freplace`] or `freplace` in C.
///
/// ```ignore
/// #[derive(Clone, Copy, Plain)]
/// #[repr(C)]
/// struct Visit { address: u32, port: u32 }
///
/// /// Accept everyone until somebody attaches a better rule.
/// #[replaceable]
/// fn welcome(visit: &Visit) -> bool {
///     true
/// }
/// ```
///
/// Call it like any other function. It takes up to five parameters: integers,
/// `bool`, a `UserPtr` or `KernelPtr`, a `Context`, or a reference to a struct
/// that is `Plain`. It returns nothing, an integer, a `bool`, an address or a
/// `Verdict`. It returns more through a `&mut` struct.
///
/// The verifier checks the function by itself and then assumes nothing about
/// what it returned or stored. Linux replaces it only if each reference is to
/// a struct, not to a number. Give the struct no type parameters, because the
/// compiler's name for it would then have to agree too.
///
/// A reference has to point to something that the program can write, even if it
/// is not `mut`. Copy a constant to a variable first.
///
/// Any program can pass null through its own declaration of the function. The
/// body then does not run, and the result is zero.
///
/// Older kernels refuse a function that returns nothing. Return an integer to
/// support them.
///
/// The name of the function is a symbol of the object, so keep it unique.
#[proc_macro_attribute]
pub fn replaceable(arguments: TokenStream, item: TokenStream) -> TokenStream {
    finish(replace::replaceable(arguments.into(), item.into()))
}

/// Replace a function of a BPF program that is already loaded.
///
/// ```ignore
/// #[freplace(welcome)]
/// fn only_https(visit: &Visit) -> bool {
///     visit.port == 443
/// }
/// ```
///
/// The target is the name of the function. Omit it when the host chooses. The
/// host also supplies the program, as `Hook::BpfFunction`. The original comes
/// back when the link closes.
///
/// The function needs the parameters and the result of the original, with the
/// types that [`macro@replaceable`] lists. The entry function of a program that
/// returns nothing gives Linux a number, so return zero as a `u32` there.
///
/// Linux compares the number and widths of the parameters and the names of
/// structs. The host also compares the sizes of the structs. Nobody compares
/// the fields, so share the definition.
///
/// Nobody can tell `&` from `&mut` either. Use the same as the original and
/// never write through `&`, in any language: the original's compiler relies on
/// it.
///
/// The original can be written in any language if it is a global function in C
/// terms, which `#[replaceable]` makes it. The entry function of a program works
/// too, if Linux has a name for the structure behind its context, as for all
/// programs that receive a packet:
///
/// ```ignore
/// #[freplace(filter)]
/// fn other(ctx: Context<Xdp>) -> Verdict<Xdp> {
///     ctx.pass()
/// }
/// ```
///
/// For other programs, such as `syscall`, `tracepoint` and `lsm`, make a
/// [`macro@replaceable`] function for the part that may change.
///
/// Linux refuses the functions of programs that are themselves replacements or
/// observe functions, such as `fentry`. A replacement may change packet data or
/// wait only if the original may. Since version 7.4, Linux also refuses to replace
/// a whole program that may sleep, and a function that such a program calls
/// outside of `rcu(|| …)`. `syscall` programs may always sleep. A program with a replaced function cannot be
/// the target of a tail call.
#[proc_macro_attribute]
pub fn freplace(target: TokenStream, item: TokenStream) -> TokenStream {
    finish(replace::freplace(target.into(), item.into()))
}

/// Mark a struct whose bytes can cross between the kernel and the host.
///
/// The struct must be `Copy`, use `#[repr(C)]` or `#[repr(transparent)]`,
/// contain only `Plain` fields and have no padding. All four are checked
/// at compile time.
#[proc_macro_derive(Plain)]
pub fn plain(item: TokenStream) -> TokenStream {
    finish(plain::expand(item.into()))
}
