//! What an entry function receives and returns. Its attribute, such as
//! [`kprobe`](super::kprobe), determines the kind of context. The selected event and target ABI
//! still determine which offsets and registers can be read.
//!
//! The context of a packet or socket program also has the methods of a
//! record, for example [`SkBuff`] for a classifier.

use core::marker::PhantomData;
use core::ops::Deref;

use super::KernelPtr;
use crate::Plain;

#[allow(
    clippy::inline_always,
    reason = "the verifier follows a record only inside the function that receives it"
)]
mod records;
pub use records::{
    DeviceAccess, FlowKeys, Lookup, ReusePortPacket, SkBuff, SkMessage, Sock, SocketCall,
    SocketOption, SysctlAccess, TcpEvent, TcpSock, XdpFrame,
};

// The host documentation lists these. Nothing on the host can call them.
#[cfg(any(target_arch = "bpf", doc))]
mod cgroup;
#[cfg(any(target_arch = "bpf", doc))]
mod packet;
#[cfg(any(target_arch = "bpf", doc))]
mod socket;
#[cfg(any(target_arch = "bpf", doc))]
mod tracing;
#[cfg(any(target_arch = "bpf", doc))]
pub(super) use packet::decided;
#[cfg(any(target_arch = "bpf", doc))]
pub use packet::{Checksum, Covered, Direction, Layer, NextHop, RouteQuery};
#[cfg(any(target_arch = "bpf", doc))]
pub use socket::HeldSock;
#[cfg(any(target_arch = "bpf", doc))]
pub use tracing::Reading;

mod sealed {
    pub trait Sealed {}
}

/// A program family, named by the marker type of its [`Context`].
pub trait Family: sealed::Sealed {
    /// The record behind the context, `()` if a program reads parameters or
    /// registers instead.
    type Record<'ctx>;

    /// The structure by which Linux recognizes the context in the type
    /// information of a program, or `u8` if it has no name.
    #[doc(hidden)]
    type Raw;
}

/// Names of the kernel's context structures. The verifier compares only the
/// name, so these need no fields.
#[allow(non_camel_case_types, missing_docs)]
#[doc(hidden)]
pub mod names {
    /// A structure that is the context of some kind of program.
    #[diagnostic::on_unimplemented(
        message = "the context of this family cannot be passed to a function that crosses programs",
        note = "Linux has no structure name for it: pass the values that the function needs"
    )]
    pub trait Named {}

    macro_rules! names {
        ($($name:ident)*) => {
            $(
                #[repr(C)]
                pub struct $name([u8; 0]);

                impl Named for $name {}
            )*
        };
    }

    names!(
        __sk_buff xdp_md bpf_sock bpf_sock_addr bpf_sock_ops sk_msg_md bpf_cgroup_dev_ctx
        bpf_sysctl bpf_sockopt sk_reuseport_md bpf_sk_lookup bpf_nf_ctx pt_regs
        bpf_perf_event_data bpf_raw_tracepoint_args
    );
}
#[doc(hidden)]
pub use names::Named;

macro_rules! kinds {
    ($($(#[$doc:meta])* $kind:ident => $record:ty, $raw:ty;)*) => {$(
        $(#[$doc])*
        pub enum $kind {}

        impl sealed::Sealed for $kind {}
        impl Family for $kind {
            type Record<'ctx> = $record;
            type Raw = $raw;
        }
    )*};
}

kinds! {
    /// Formatted tracepoint record (`tracepoint`).
    TracePoint => (), u8;
    /// Raw tracepoint argument slots (`raw_tp`, `raw_tp_writable`).
    RawTracePoint => (), names::bpf_raw_tracepoint_args;
    /// Typed tracepoint argument slots (`tp_btf`).
    BtfTracePoint => (), u8;
    /// BTF function entry (`fentry`, `fentry_multi`).
    FEntry => (), u8;
    /// BTF function exit (`fexit`, `fexit_multi`).
    FExit => (), u8;
    /// Replacement of a function's result (`fmod_ret`).
    ModifyReturn => (), u8;
    /// BTF function entry and exit (`fsession`, `fsession_multi`).
    FSession => (), u8;
    /// Security hook (`lsm`).
    Lsm => (), u8;
    /// Security hook for a cgroup (`lsm_cgroup`).
    LsmCgroup => (), u8;
    /// Walk over kernel objects (`iter`).
    Iterator => (), u8;
    /// Dynamic kernel function entry (`kprobe`, `kprobe_multi`).
    KProbe => (), names::pt_regs;
    /// Dynamic kernel function return (`kretprobe`, `kretprobe_multi`).
    KRetProbe => (), names::pt_regs;
    /// Dynamic kernel function entry and return (`kprobe_session`).
    KProbeSession => (), names::pt_regs;
    /// Application function entry (`uprobe`, `uprobe_multi`).
    UProbe => (), names::pt_regs;
    /// Application function return (`uretprobe`, `uretprobe_multi`).
    URetProbe => (), names::pt_regs;
    /// Application function entry and return (`uprobe_session`).
    UProbeSession => (), names::pt_regs;
    /// Application marker (`usdt`).
    Usdt => (), names::pt_regs;
    /// Performance counter sample (`perf_event`).
    PerfEvent => (), names::bpf_perf_event_data;
    /// Pulses of an infrared receiver (`lirc_mode2`).
    Infrared => (), u8;
    /// Program that a process runs directly (`syscall`).
    Syscall => (), u8;
    /// Function that the kernel calls through a structure (`struct_ops`).
    StructOps => (), u8;

    /// Socket filter on a fresh application socket (`socket`). Linux refuses
    /// `read` and `write` here, and allows only some of the fields.
    SocketFilter => SkBuff<'ctx>, names::__sk_buff;
    /// Interface receive path before normal network processing (`xdp`,
    /// `xdp_devmap`, `xdp_cpumap`).
    Xdp => XdpFrame<'ctx>, names::xdp_md;
    /// Interface ingress through a TCX link (`tcx_ingress`).
    TcxIngress => SkBuff<'ctx>, names::__sk_buff;
    /// Interface egress through a TCX link (`tcx_egress`).
    TcxEgress => SkBuff<'ctx>, names::__sk_buff;
    /// Transmission by a netkit device (`netkit_primary`, `netkit_peer`).
    Netkit => SkBuff<'ctx>, names::__sk_buff;
    /// Traffic control classifier (`tc`).
    Classifier => SkBuff<'ctx>, names::__sk_buff;
    /// Traffic control action (`tc_action`).
    Action => SkBuff<'ctx>, names::__sk_buff;
    /// Netfilter hook (`netfilter`).
    Netfilter => (), names::bpf_nf_ctx;
    /// Packets that arrive through a route (`lwt_in`).
    RouteReceive => SkBuff<'ctx>, names::__sk_buff;
    /// Packets that a route is about to pass on (`lwt_out`,
    /// `lwt_seg6local`).
    Route => SkBuff<'ctx>, names::__sk_buff;
    /// Packets that a route transmits (`lwt_xmit`).
    RouteTransmit => SkBuff<'ctx>, names::__sk_buff;
    /// Ingress to sockets belonging to a cgroup (`cgroup_ingress`).
    CgroupIngress => SkBuff<'ctx>, names::__sk_buff;
    /// Egress from sockets belonging to a cgroup (`cgroup_egress`).
    CgroupEgress => SkBuff<'ctx>, names::__sk_buff;

    /// Choice in a group of sockets that share a port (`sk_reuseport`).
    ReusePort => ReusePortPacket<'ctx>, names::sk_reuseport_md;
    /// Length of the next message in a stream (`sk_skb_stream_parser`).
    StreamParser => SkBuff<'ctx>, names::__sk_buff;
    /// Data that a socket receives (`sk_skb_verdict`,
    /// `sk_skb_stream_verdict`).
    SocketReceive => SkBuff<'ctx>, names::__sk_buff;
    /// Data that a socket sends (`sk_msg`).
    SocketSend => SkMessage<'ctx>, names::sk_msg_md;
    /// Choice of the socket for a new flow (`sk_lookup`).
    SocketLookup => Lookup<'ctx>, names::bpf_sk_lookup;
    /// Header parser (`flow_dissector`).
    FlowDissector => SkBuff<'ctx>, names::__sk_buff;

    /// Creation, release or bind of a socket (`cgroup_sock_create` and
    /// others).
    CgroupSock => Sock<'ctx>, names::bpf_sock;
    /// Socket call with an address (`cgroup_connect4` and others).
    CgroupSockAddr => SocketCall<'ctx>, names::bpf_sock_addr;
    /// Socket option call (`cgroup_getsockopt`, `cgroup_setsockopt`).
    CgroupSockOpt => SocketOption<'ctx>, names::bpf_sockopt;
    /// Access to a sysctl (`cgroup_sysctl`).
    CgroupSysctl => SysctlAccess<'ctx>, names::bpf_sysctl;
    /// Access to a device node (`cgroup_dev`).
    CgroupDevice => DeviceAccess<'ctx>, names::bpf_cgroup_dev_ctx;
    /// TCP connection events (`sockops`).
    SockOps => TcpEvent<'ctx>, names::bpf_sock_ops;
}

/// What an entry function of the family `Kind` can return.
#[diagnostic::on_unimplemented(
    message = "a program of the family `{Kind}` cannot return `{Self}`",
    note = "a program that decides returns the `Verdict<{Kind}>` that a method of its context makes, such as `ctx.pass()` or `ctx.allow()`",
    note = "the documentation of its attribute names any other type"
)]
pub trait Returns<Kind>: sealed::Sealed {
    /// The value the kernel receives.
    #[doc(hidden)]
    fn code(self) -> u64;
}

impl sealed::Sealed for () {}

macro_rules! nothing {
    ($($kind:ident)* => $code:literal) => {$(
        impl Returns<$kind> for () {
            #[inline]
            fn code(self) -> u64 {
                $code
            }
        }
    )*};
}

nothing!(TracePoint RawTracePoint BtfTracePoint FEntry FExit FSession Lsm Iterator => 0);
nothing!(KProbe KRetProbe KProbeSession UProbe URetProbe UProbeSession Usdt => 0);
nothing!(PerfEvent Infrared Syscall StructOps => 0);

// Zero would tell the kernel that the program failed.
nothing!(SockOps => 1);

impl sealed::Sealed for i32 {}

macro_rules! numbers {
    ($($kind:ident)*) => {$(
        impl Returns<$kind> for i32 {
            // Some functions return a 64-bit number, so keep the sign.
            #[allow(clippy::cast_sign_loss)]
            #[inline]
            fn code(self) -> u64 {
                i64::from(self) as u64
            }
        }
    )*};
}

numbers!(ModifyReturn Lsm StreamParser Syscall);

macro_rules! callbacks {
    ($($ty:ty)*) => {$(
        impl Returns<StructOps> for $ty {
            // The kernel reads the width of its prototype. Keep the sign for
            // a prototype that is wider than this.
            #[allow(clippy::cast_sign_loss, clippy::cast_lossless, trivial_numeric_casts)]
            #[inline]
            fn code(self) -> u64 {
                self as u64
            }
        }
    )*};
}

callbacks!(bool u8 u16 u32 u64 i8 i16 i32 i64);

macro_rules! sealed {
    ($($ty:ty)*) => {$(impl sealed::Sealed for $ty {})*};
}

sealed!(bool u8 u16 u32 u64 i8 i16 i64);

impl<T> sealed::Sealed for KernelPtr<T> {}
impl<T> Returns<StructOps> for KernelPtr<T> {
    #[inline]
    fn code(self) -> u64 {
        self.address()
    }
}

/// Convert an entry function's result, for the attribute macros.
#[inline]
pub fn finish<Kind, Result: Returns<Kind>>(result: Result) -> u64 {
    result.code()
}

/// What the kernel does next, for example with this packet.
///
/// Get one from a method of the context such as `ctx.pass()`. The numbers
/// differ between families, and zero discards the packet in some of them, so
/// a verdict belongs to one family:
///
/// ```compile_fail
/// use rsl_ebpf::producer::context::{TcxIngress, Verdict, Xdp};
/// fn wrong(verdict: Verdict<Xdp>) -> Verdict<TcxIngress> {
///     verdict
/// }
/// ```
#[must_use = "return the verdict from the entry function"]
pub struct Verdict<Kind> {
    /// Family-specific return value.
    code: u32,

    /// Prevents one family's value from reaching another.
    kind: PhantomData<fn() -> Kind>,
}

impl<Kind> sealed::Sealed for Verdict<Kind> {}

impl<Kind> Verdict<Kind> {
    /// Use a kernel return code that has no named method here. The verifier
    /// checks the range for some families only.
    #[inline]
    pub const fn from_code(code: u32) -> Self {
        Self {
            code,
            kind: PhantomData,
        }
    }

    /// The kernel's number for this verdict.
    #[inline]
    pub(super) const fn code(&self) -> u32 {
        self.code
    }
}

macro_rules! verdicts {
    ($($kind:ident {$(
        $(#[$doc:meta])* $name:ident = $code:expr;
    )*})*) => {$(
        impl Returns<$kind> for Verdict<$kind> {
            #[inline]
            fn code(self) -> u64 {
                u64::from(self.code)
            }
        }

        impl Context<'_, $kind> {$(
            $(#[$doc])*
            #[inline]
            pub const fn $name(&self) -> Verdict<$kind> {
                Verdict::from_code($code)
            }
        )*}
    )*};
}

/// Go on without a decision (`TCX_NEXT`, `TC_ACT_UNSPEC`).
const NEXT: u32 = u32::MAX;

verdicts! {
    SocketFilter {
        /// Accept the complete datagram without truncation.
        pass = u32::MAX;
        /// Discard the datagram. The sender does not notice.
        drop = 0;
    }
    Xdp {
        /// Continue through the network stack (`XDP_PASS`).
        pass = 2;
        /// Discard the packet (`XDP_DROP`).
        drop = 1;
        /// Send the packet back out of the interface that received it
        /// (`XDP_TX`).
        transmit = 3;
        /// Discard the packet and report an error at the tracepoint
        /// `xdp::xdp_exception` (`XDP_ABORTED`).
        abort = 0;
    }
    TcxIngress {
        /// Continue through the ingress chain (`TCX_NEXT`).
        pass = NEXT;
        /// Accept the packet and skip the rest of the chain (`TCX_PASS`).
        accept = 0;
        /// Discard the packet (`TCX_DROP`).
        drop = 2;
    }
    TcxEgress {
        /// Continue through the egress chain (`TCX_NEXT`).
        pass = NEXT;
        /// Accept the packet and skip the rest of the chain (`TCX_PASS`).
        accept = 0;
        /// Discard the packet (`TCX_DROP`).
        drop = 2;
    }
    Netkit {
        /// Continue with the next program, or the device's own policy after
        /// the last one (`NETKIT_NEXT`).
        pass = NEXT;
        /// Accept the packet and skip the other programs (`NETKIT_PASS`).
        accept = 0;
        /// Discard the packet (`NETKIT_DROP`).
        drop = 2;
    }
    Classifier {
        /// Accept the packet (`TC_ACT_OK`).
        pass = 0;
        /// Discard the packet (`TC_ACT_SHOT`).
        drop = 2;
        /// Ask the next classifier (`TC_ACT_UNSPEC`).
        next = NEXT;
    }
    Action {
        /// Accept the packet (`TC_ACT_OK`).
        pass = 0;
        /// Discard the packet (`TC_ACT_SHOT`).
        drop = 2;
        /// Continue with the next action (`TC_ACT_PIPE`).
        next = 3;
    }
    Netfilter {
        /// Continue through the hook (`NF_ACCEPT`).
        pass = 1;
        /// Discard the packet (`NF_DROP`).
        drop = 0;
    }
    Route {
        /// Continue with the packet (`BPF_OK`).
        pass = 0;
        /// Discard the packet (`BPF_DROP`).
        drop = 2;
    }
    RouteReceive {
        /// Continue with the packet (`BPF_OK`).
        pass = 0;
        /// Discard the packet (`BPF_DROP`).
        drop = 2;
        /// Route the changed packet again (`BPF_LWT_REROUTE`).
        reroute = 128;
    }
    RouteTransmit {
        /// Continue with the packet (`BPF_OK`).
        pass = 0;
        /// Discard the packet (`BPF_DROP`).
        drop = 2;
        /// Route the changed packet again (`BPF_LWT_REROUTE`).
        reroute = 128;
    }
    CgroupIngress {
        /// Allow the incoming packet.
        pass = 1;
        /// Discard the incoming packet.
        drop = 0;
    }
    CgroupEgress {
        /// Allow the outgoing packet without marking congestion.
        pass = 1;
        /// Discard the outgoing packet. The sender gets `EPERM`.
        drop = 0;
        /// Allow the outgoing packet and tell the sender to slow down.
        pass_congested = 3;
        /// Discard the outgoing packet and tell the sender to slow down.
        drop_congested = 2;
    }
    ReusePort {
        /// Use the socket that the program chose, or the kernel's choice.
        pass = 1;
        /// Discard the packet.
        drop = 0;
    }
    SocketReceive {
        /// Deliver the data, to another socket if the program redirected it.
        pass = 1;
        /// Discard the data.
        drop = 0;
    }
    SocketSend {
        /// Send the data, to another socket if the program redirected it.
        pass = 1;
        /// Discard the data. The sender gets `EACCES`, now and for all later
        /// data of this socket, without another run of the program.
        drop = 0;
    }
    SocketLookup {
        /// Use the socket that the program chose, or the kernel's choice.
        pass = 1;
        /// Refuse the flow.
        drop = 0;
    }
    FlowDissector {
        /// Use the keys that the program stored (`BPF_OK`).
        pass = 0;
        /// Report that the headers cannot be parsed (`BPF_DROP`).
        drop = 2;
        /// Let the kernel parse the packet (`BPF_FLOW_DISSECTOR_CONTINUE`).
        next = 129;
    }
    CgroupSock {
        /// Allow the call.
        allow = 1;
        /// Make the call fail with `EPERM`. The release of a socket cannot fail
        /// and ignores this.
        deny = 0;
    }
    CgroupSockAddr {
        /// Allow the call. After a receive and for the name of a socket this
        /// is the only choice.
        allow = 1;
        /// Make the call fail with `EPERM`.
        deny = 0;
        /// Allow a bind, also to a port below 1024 without the capability.
        allow_privileged = 3;
    }
    CgroupSockOpt {
        /// Allow the call.
        allow = 1;
        /// Make the call fail with `EPERM`.
        deny = 0;
    }
    CgroupSysctl {
        /// Allow the access.
        allow = 1;
        /// Make the access fail with `EPERM`.
        deny = 0;
    }
    CgroupDevice {
        /// Allow the access.
        allow = 1;
        /// Make the access fail with `EPERM`.
        deny = 0;
    }
    LsmCgroup {
        /// Allow the operation.
        allow = 1;
        /// Make the operation fail with `EPERM`.
        deny = 0;
    }
    KProbeSession {
        /// At the entry: also run this program at the return.
        follow = 0;
        /// At the entry: do not run this program at the return.
        skip_return = 1;
    }
    UProbeSession {
        /// At the entry: also run this program at the return.
        follow = 0;
        /// At the entry: do not run this program at the return.
        skip_return = 1;
    }
    Iterator {
        /// Continue with the next object.
        next = 0;
        /// Show the same object again.
        repeat = 1;
    }
}

impl Context<'_, SocketFilter> {
    /// Accept the datagram but keep only the first bytes. Zero discards it.
    #[inline]
    pub const fn truncate(&self, bytes: u32) -> Verdict<SocketFilter> {
        Verdict::from_code(bytes)
    }
}

/// A borrowed kernel invocation. Copies refer to the same one. Safe code
/// cannot construct one or change its family. Raw pointers remain subject to the event contract.
///
/// ```compile_fail
/// use rsl_ebpf::producer::context::{Context, TracePoint};
/// fn wrong(ctx: Context<'_, TracePoint>) -> u64 {
///     // A formatted tracepoint is not a sampling context.
///     unsafe { ctx.x86_sample_period() }
/// }
/// ```
///
/// ```compile_fail
/// use rsl_ebpf::producer::context::{Context, PerfEvent};
/// let pointer = core::ptr::null();
/// let forged = Context::<PerfEvent>::from_raw(&pointer);
/// ```
pub struct Context<'ctx, Kind> {
    /// Kept tied to the entry's local argument, with no claim about
    /// the extent of the memory it addresses.
    pointer: &'ctx *const u8,

    /// The program family, distinct even for shared Linux program types.
    kind: PhantomData<Kind>,
}

// A derive would also ask Kind for these.
impl<Kind> Clone for Context<'_, Kind> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<Kind> Copy for Context<'_, Kind> {}

impl<'ctx, Kind> Context<'ctx, Kind> {
    /// Constructed by the BPF entry macro.
    ///
    /// # Safety
    ///
    /// The pointer must be the unmodified live context of this exact
    /// family. Its invocation must last for the entire borrow.
    #[doc(hidden)]
    #[inline]
    #[must_use]
    pub unsafe fn from_raw(pointer: &'ctx *const u8) -> Self {
        Self {
            pointer,
            kind: PhantomData,
        }
    }

    /// Original context for a helper. Dereferencing it requires the
    /// event's layout and the architecture's alignment guarantees.
    #[inline]
    #[must_use]
    pub fn as_ptr(&self) -> *const u8 {
        *self.pointer
    }
}

impl<'ctx, Kind: Family> Deref for Context<'ctx, Kind> {
    type Target = Kind::Record<'ctx>;

    #[inline]
    fn deref(&self) -> &Kind::Record<'ctx> {
        // SAFETY: Only this module implements the sealed Family. A record is
        // `()` or a transparent wrapper of the address that this field
        // borrows, and the address is a live record of this family.
        unsafe { &*(&raw const *self.pointer).cast() }
    }
}

// Every family here receives an array of aligned 64-bit argument slots.
// The entry's pointer type is what lost that alignment.
macro_rules! arguments {
    ($($kind:ident)*) => {$(
        impl Context<'_, $kind> {
            /// Read an argument of the traced event or function by position,
            /// starting from zero. Use a constant index.
            ///
            /// # Safety
            ///
            /// The target must have more than `index` arguments. After the
            /// arguments of an `fexit` target comes its return value.
            #[allow(clippy::cast_ptr_alignment)]
            #[inline]
            #[must_use]
            pub unsafe fn arg(&self, index: usize) -> u64 {
                // SAFETY: The kernel stores each argument in an aligned
                // 64-bit slot and the caller supplies a slot that exists.
                unsafe { self.as_ptr().cast::<u64>().add(index).read() }
            }
        }
    )*};
}

arguments!(RawTracePoint BtfTracePoint FEntry FExit ModifyReturn FSession Lsm LsmCgroup);

// Every family here receives the interrupted registers.
macro_rules! registers {
    ($($kind:ident)*) => {$(
        impl Context<'_, $kind> {
            /// Read a register saved at this probe. Use a constant register.
            ///
            /// # Safety
            ///
            /// The observed machine must be x86-64.
            #[inline]
            #[must_use]
            pub unsafe fn x86_register(&self, register: super::x86_64::Register) -> u64 {
                // SAFETY: The context starts with an aligned pt_regs, whose
                // architecture the caller vouches for.
                unsafe { register.read(self.as_ptr().cast()) }
            }

            /// Read a register saved at this probe. Use a constant register.
            ///
            /// In a program for many kernel functions, Linux saves only `X0` to
            /// `X8`, `X29`, `X30`, `Sp` and `Pc`.
            ///
            /// # Safety
            ///
            /// The observed machine must be arm64.
            #[inline]
            #[must_use]
            pub unsafe fn aarch64_register(&self, register: super::aarch64::Register) -> u64 {
                // SAFETY: The context starts with an aligned pt_regs, whose
                // architecture the caller vouches for.
                unsafe { register.read(self.as_ptr().cast()) }
            }

            /// Read a register saved at this probe. Use a constant register.
            ///
            /// # Safety
            ///
            /// The observed machine must be s390x.
            #[inline]
            #[must_use]
            pub unsafe fn s390x_register(&self, register: super::s390x::Register) -> u64 {
                // SAFETY: The context starts with an aligned pt_regs, whose
                // architecture the caller vouches for.
                unsafe { register.read(self.as_ptr().cast()) }
            }

            /// Read a register saved at this probe. Use a constant register.
            ///
            /// # Safety
            ///
            /// The observed machine must be riscv64.
            #[inline]
            #[must_use]
            pub unsafe fn riscv64_register(&self, register: super::riscv64::Register) -> u64 {
                // SAFETY: The context starts with an aligned pt_regs, whose
                // architecture the caller vouches for.
                unsafe { register.read(self.as_ptr().cast()) }
            }

            /// Read a register saved at this probe. Use a constant register.
            ///
            /// # Safety
            ///
            /// The observed machine must be powerpc64.
            #[inline]
            #[must_use]
            pub unsafe fn powerpc64_register(&self, register: super::powerpc64::Register) -> u64 {
                // SAFETY: The context starts with an aligned pt_regs, whose
                // architecture the caller vouches for.
                unsafe { register.read(self.as_ptr().cast()) }
            }

            /// Read a register saved at this probe. Use a constant register.
            ///
            /// # Safety
            ///
            /// The observed machine must be loongarch64.
            #[inline]
            #[must_use]
            pub unsafe fn loongarch64_register(&self, register: super::loongarch64::Register) -> u64 {
                // SAFETY: The context starts with an aligned pt_regs, whose
                // architecture the caller vouches for.
                unsafe { register.read(self.as_ptr().cast()) }
            }

            /// Read a register saved at this probe. Use a constant register.
            ///
            /// # Safety
            ///
            /// The observed machine must be 32-bit ARM.
            #[inline]
            #[must_use]
            pub unsafe fn arm_register(&self, register: super::arm::Register) -> u32 {
                // SAFETY: The context starts with an aligned pt_regs, whose
                // architecture the caller vouches for.
                unsafe { register.read(self.as_ptr().cast()) }
            }

            /// Read a register saved at this probe. Use a constant register.
            ///
            /// # Safety
            ///
            /// The observed machine must be mips64.
            #[inline]
            #[must_use]
            pub unsafe fn mips64_register(&self, register: super::mips64::Register) -> u64 {
                // SAFETY: The context starts with an aligned pt_regs, whose
                // architecture the caller vouches for.
                unsafe { register.read(self.as_ptr().cast()) }
            }

            /// Read a register saved at this probe. Use a constant register.
            ///
            /// # Safety
            ///
            /// The observed machine must be 32-bit `PowerPC`.
            #[inline]
            #[must_use]
            pub unsafe fn powerpc_register(&self, register: super::powerpc::Register) -> u32 {
                // SAFETY: The context starts with an aligned pt_regs, whose
                // architecture the caller vouches for.
                unsafe { register.read(self.as_ptr().cast()) }
            }
        }
    )*};
}

registers!(KProbe KRetProbe KProbeSession UProbe URetProbe UProbeSession Usdt);

impl Context<'_, PerfEvent> {
    /// Read the weight of an x86-64 sample in counter units.
    ///
    /// # Safety
    ///
    /// The observed kernel must use the x86-64 perf event layout.
    #[inline]
    #[must_use]
    pub unsafe fn x86_sample_period(&self) -> u64 {
        // SAFETY: The entry establishes the family, the caller the ABI.
        unsafe { super::x86_64::sample_period(self.as_ptr().cast()) }
    }

    /// Read the weight of an arm64 sample in counter units.
    ///
    /// # Safety
    ///
    /// The observed kernel must use the arm64 perf event layout.
    #[inline]
    #[must_use]
    pub unsafe fn aarch64_sample_period(&self) -> u64 {
        // SAFETY: The entry establishes the family, the caller the ABI.
        unsafe { super::aarch64::sample_period(self.as_ptr().cast()) }
    }

    /// Read the weight of an s390x sample in counter units.
    ///
    /// # Safety
    ///
    /// The observed kernel must use the s390x perf event layout.
    #[inline]
    #[must_use]
    pub unsafe fn s390x_sample_period(&self) -> u64 {
        // SAFETY: The entry establishes the family, the caller the ABI.
        unsafe { super::s390x::sample_period(self.as_ptr().cast()) }
    }

    /// Read the weight of a riscv64 sample in counter units.
    ///
    /// # Safety
    ///
    /// The observed kernel must use the riscv64 perf event layout.
    #[inline]
    #[must_use]
    pub unsafe fn riscv64_sample_period(&self) -> u64 {
        // SAFETY: The entry establishes the family, the caller the ABI.
        unsafe { super::riscv64::sample_period(self.as_ptr().cast()) }
    }

    /// Read the weight of a powerpc64 sample in counter units.
    ///
    /// # Safety
    ///
    /// The observed kernel must use the powerpc64 perf event layout.
    #[inline]
    #[must_use]
    pub unsafe fn powerpc64_sample_period(&self) -> u64 {
        // SAFETY: The entry establishes the family, the caller the ABI.
        unsafe { super::powerpc64::sample_period(self.as_ptr().cast()) }
    }

    /// Read the weight of a loongarch64 sample in counter units.
    ///
    /// # Safety
    ///
    /// The observed kernel must use the loongarch64 perf event layout.
    #[inline]
    #[must_use]
    pub unsafe fn loongarch64_sample_period(&self) -> u64 {
        // SAFETY: The entry establishes the family, the caller the ABI.
        unsafe { super::loongarch64::sample_period(self.as_ptr().cast()) }
    }

    /// Read the weight of a 32-bit ARM sample in counter units.
    ///
    /// # Safety
    ///
    /// The observed kernel must use the 32-bit ARM perf event layout.
    #[inline]
    #[must_use]
    pub unsafe fn arm_sample_period(&self) -> u64 {
        // SAFETY: The entry establishes the family, the caller the ABI.
        unsafe { super::arm::sample_period(self.as_ptr().cast()) }
    }

    /// Read the weight of a mips64 sample in counter units.
    ///
    /// # Safety
    ///
    /// The observed kernel must use the mips64 perf event layout.
    #[inline]
    #[must_use]
    pub unsafe fn mips64_sample_period(&self) -> u64 {
        // SAFETY: The entry establishes the family, the caller the ABI.
        unsafe { super::mips64::sample_period(self.as_ptr().cast()) }
    }

    /// Read the weight of a 32-bit `PowerPC` sample in counter units.
    ///
    /// # Safety
    ///
    /// The observed kernel must use the 32-bit `PowerPC` perf event layout.
    #[inline]
    #[must_use]
    pub unsafe fn powerpc_sample_period(&self) -> u64 {
        // SAFETY: The entry establishes the family, the caller the ABI.
        unsafe { super::powerpc::sample_period(self.as_ptr().cast()) }
    }

    /// Capture a call chain for this interrupt without permitting
    /// replacement of a live stack ID.
    ///
    /// # Errors
    ///
    /// Propagates negative helper results, including unavailable stacks.
    #[cfg(any(target_arch = "bpf", doc))]
    #[inline]
    pub fn stack_id<const DEPTH: usize>(
        &self,
        map: &'static super::StackTrace<DEPTH>,
        space: crate::stack::Space,
        skip: u8,
    ) -> Result<crate::stack::Id, i64> {
        // SAFETY: This is the unmodified live perf-event context.
        unsafe { map.capture(self.as_ptr(), space, skip) }
    }
}

// Every family here belongs to a program type that has helper 174.
#[cfg(any(target_arch = "bpf", doc))]
macro_rules! cookies {
    ($($kind:ident)*) => {$(
        impl Context<'_, $kind> {
            /// The number that the host gave to this attachment, or zero.
            /// For a USDT event RSL numbers the sites from one.
            #[inline]
            #[must_use]
            pub fn cookie(&self) -> u64 {
                // SAFETY: This is the unmodified live context.
                unsafe { super::attach_cookie(self.as_ptr()) }
            }
        }
    )*};
}

#[cfg(any(target_arch = "bpf", doc))]
cookies!(TracePoint RawTracePoint BtfTracePoint FEntry FExit ModifyReturn FSession Lsm);
#[cfg(any(target_arch = "bpf", doc))]
cookies!(KProbe KRetProbe KProbeSession UProbe URetProbe UProbeSession Usdt PerfEvent);

impl<'ctx> Context<'ctx, FlowDissector> {
    /// Where to store what the program finds in the headers.
    #[inline]
    #[must_use]
    pub fn keys(&self) -> FlowKeys<'ctx> {
        SkBuff::keys(self)
    }
}

impl Context<'_, Infrared> {
    /// Kind of the sample, one of the `LIRC_MODE2_*` constants. The upper
    /// eight bits of the word that Linux passes.
    #[inline]
    #[must_use]
    pub fn sample_kind(&self) -> u32 {
        self.sample() & 0xff00_0000
    }

    /// Length of the pulse or space in microseconds.
    #[inline]
    #[must_use]
    pub fn microseconds(&self) -> u32 {
        self.sample() & 0x00ff_ffff
    }

    #[allow(clippy::cast_ptr_alignment)]
    #[inline]
    fn sample(&self) -> u32 {
        // SAFETY: The context of this family is one aligned word.
        unsafe { self.as_ptr().cast::<u32>().read_volatile() }
    }
}

impl Context<'_, Syscall> {
    /// Copy the value that the host passed. The host has to pass at least as
    /// many bytes, or Linux does not run the program.
    #[allow(clippy::cast_ptr_alignment)]
    #[inline]
    #[must_use]
    pub fn input<T: Plain>(&self) -> T {
        const { assert!(align_of::<T>() <= 8) };

        // SAFETY: Linux checks the size of its aligned, initialized buffer
        // against the program before each run. Any bytes are a T.
        unsafe { self.as_ptr().cast::<T>().read_volatile() }
    }

    /// Replace the value, which the host gets back after the run.
    #[allow(clippy::cast_ptr_alignment)]
    #[inline]
    pub fn output<T: Plain>(&self, value: &T) {
        const { assert!(align_of::<T>() <= 8) };

        // SAFETY: As above, and a program of this family can change it.
        unsafe { self.as_ptr().cast_mut().cast::<T>().write_volatile(*value) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pass_value_and_context_field_uses_the_correct_hook_abi() {
        fn context<T>(pointer: &*const u8) -> Context<'_, T> {
            Context {
                pointer,
                kind: PhantomData,
            }
        }

        // Test storage models the exact aligned prefix of each context.
        let words = [72u32, 0, 0, 7];
        let raw = words.as_ptr().cast();
        let xdp = context::<Xdp>(&raw);
        assert_eq!(xdp.ingress_ifindex(), 7);
        assert_eq!(xdp.pass().code, 2);
        let socket = context::<SocketFilter>(&raw);
        assert_eq!(socket.packet_len(), 72);
        assert_eq!(socket.pass().code, u32::MAX);
        assert_eq!(context::<TcxIngress>(&raw).pass().code, u32::MAX);
        assert_eq!(context::<TcxEgress>(&raw).pass().code, u32::MAX);
        assert_eq!(context::<CgroupIngress>(&raw).pass().code, 1);
        assert_eq!(context::<CgroupEgress>(&raw).pass().code, 1);
    }
}
