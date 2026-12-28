//! Write the kernel half of an observer in ordinary Rust.
//!
//! Declare maps and globals as statics, mark each entry function with its
//! hook, and finish the object with [`object!`](crate::object).
//!
//! ```ignore
//! #![no_std]
//! #![no_main]
//!
//! use rsl_ebpf::producer::{Counters, HashMap, Ring, ThreadFilter};
//! use rsl_ebpf::producer::{global, map, monotonic_ns, pid_tgid, syscall_enter, syscall_exit};
//! use rsl_ebpf::{Plain, maps::Update};
//!
//! rsl_ebpf::object!(license: "GPL");
//!
//! // Share this struct's source file with the host.
//! #[derive(Clone, Copy, Plain)]
//! #[repr(C)]
//! struct Latency {
//!     thread: u64,
//!     nanos: u64,
//! }
//!
//! #[map]
//! static STARTS: HashMap<u64, u64> = HashMap::new(1024);
//!
//! #[map]
//! static EVENTS: Ring<Latency> = Ring::new(64 * 1024);
//!
//! #[map]
//! static LOST: Counters = Counters::new(1);
//!
//! #[global]
//! static OWNER: ThreadFilter = ThreadFilter::disabled();
//!
//! #[syscall_enter(getpid)]
//! fn enter() {
//!     if OWNER.is_current() {
//!         let _ = STARTS.update(&pid_tgid(), &monotonic_ns(), Update::Any);
//!     }
//! }
//!
//! #[syscall_exit(getpid)]
//! fn leave() {
//!     let thread = pid_tgid();
//!     let Some(start) = STARTS.get(&thread) else { return };
//!     let _ = STARTS.delete(&thread);
//!     let nanos = monotonic_ns().wrapping_sub(start);
//!     if !EVENTS.send(&Latency { thread, nanos }) {
//!         let _ = LOST.increment(0);
//!     }
//! }
//! ```
//!
//! The declarations also compile on the host, for ABI tests. The attributes,
//! [`object!`](crate::object) and every method that calls a kernel helper need
//! the BPF target. That target needs `core` and no crate features.
//!
//! # Choose a hook
//!
//! An attribute has the name of its ELF section, with `_` between the parts.
//! Four differ: `syscall_enter` and `syscall_exit` are tracepoints,
//! `tc_action` is `action`, and `cgroup_ingress` and `cgroup_egress` are
//! `cgroup_skb/ingress` and `cgroup_skb/egress`.
//!
//! | Observe | Target | Parameters |
//! |---|---|---|
//! | [`syscall_enter`] | `execve`, required | Arguments of the call |
//! | [`syscall_exit`] | `execve`, required | Its result |
//! | [`raw_tp`], [`raw_tp_writable`], [`tp_btf`] | `sys_enter` | Arguments of the event |
//! | [`fentry`] | `tcp_v4_connect` | Arguments of the function |
//! | [`fexit`], [`fsession`] | `tcp_v4_connect` | The arguments and then the result |
//! | [`iter`] | `task` | Fields of the object |
//! | [`macro@tracepoint`] | `sched::sched_switch` | |
//! | [`kprobe`], [`kretprobe`], [`kprobe_session`] | `tcp_v4_connect` | |
//! | [`uprobe`], [`uretprobe`], [`uprobe_session`], [`usdt`] | | |
//! | [`perf_event`], [`lirc_mode2`] | | |
//!
//! Several functions share one program and one link with [`fentry_multi`],
//! [`fexit_multi`], [`fsession_multi`], [`kprobe_multi`],
//! [`kretprobe_multi`], [`uprobe_multi`] and [`uretprobe_multi`].
//!
//! | Decide | Attributes |
//! |---|---|
//! | A security hook or function result | [`lsm`], [`lsm_cgroup`], [`fmod_ret`] |
//! | A packet at an interface | [`xdp`], [`xdp_devmap`], [`xdp_cpumap`], [`tcx_ingress`], [`tcx_egress`], [`netkit_primary`], [`netkit_peer`], [`tc`], [`tc_action`] |
//! | A packet elsewhere | [`netfilter`], [`lwt_in`], [`lwt_out`], [`lwt_xmit`], [`lwt_seg6local`], [`flow_dissector`], [`cgroup_ingress`], [`cgroup_egress`] |
//! | Data of a socket | [`socket`], [`sk_skb_verdict`], [`sk_skb_stream_parser`], [`sk_skb_stream_verdict`], [`sk_msg`] |
//! | Which socket gets a packet | [`sk_lookup`], [`sk_reuseport`], [`sk_reuseport_migrate`] |
//! | A TCP connection | [`sockops`] |
//! | A socket call in a cgroup | [`cgroup_sock_create`], [`cgroup_bind4`], [`cgroup_connect4`], [`cgroup_sendmsg4`], [`cgroup_getsockopt`] and the others that start with `cgroup_` |
//! | Another call in a cgroup | [`cgroup_sysctl`], [`cgroup_dev`] |
//!
//! A [`syscall`](macro@syscall) program runs when a process asks for it.
//!
//! Leave out the target when the host chooses it. Quote it only if it is
//! not a Rust name, such as `"vfs_read.cold"`.
//!
//! Every function can take a [`Context`](context::Context) of its own family
//! as the first parameter. A program that decides something returns a
//! [`Verdict`](context::Verdict), which a method of the context creates:
//!
//! ```ignore
//! #[cgroup_connect4]
//! fn connect(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
//!     if ctx.port() == 25 { ctx.deny() } else { ctx.allow() }
//! }
//! ```
//!
//! The word `sleepable` after the target permits kernel functions that wait,
//! for example `#[lsm(file_open, sleepable)]`, on the hooks where Linux allows
//! it. [`UserPtr::read_waiting`] needs it. `#[xdp(frags)]` accepts packets
//! that are larger than one page.
//!
//! # Read the arguments
//!
//! ```ignore
//! #[syscall_enter(execve)]
//! fn exec(filename: UserPtr<u8>) {
//!     let Ok(filename) = filename.read_text::<128>() else { return };
//!     let _ = EVENTS.send(&Exec { command: command(), filename });
//! }
//! ```
//!
//! Parameters are matched by position. An integer arrives as a value and needs
//! the width of the C type, so an `int` is an `i32`. A
//! [`UserPtr`] or [`KernelPtr`] is an address, and reading it copies what is
//! there. A read can fail, even for a valid address, because most programs
//! cannot wait for memory that is not loaded.
//!
//! All values of a program share 512 bytes of stack. A [`Text`](crate::Text)
//! that a program reads has at most 128 bytes.
//!
//! # Call the kernel
//!
//! Functions about the machine and the current thread are in this module.
//! What depends on the event is a method of the context, so it exists only
//! for the programs that can use it.
//!
//! | To | Use |
//! |---|---|
//! | Read a clock | [`monotonic_ns`], [`boot_ns`], [`tai_ns`], [`coarse_ns`], [`jiffies`] |
//! | Name the current thread | [`pid_tgid`], [`command`], [`uid`], [`gid`], [`cgroup_id`], [`cgroup_ancestor_id`], [`task`] |
//! | Stop it | [`signal`], [`signal_thread`] |
//! | Repeat something often | [`repeat`] |
//! | Look at a value while debugging | [`print!`](crate::print) |
//! | Read or change a packet | [`SkBuff`](context::SkBuff), [`XdpFrame`](context::XdpFrame), [`SkMessage`](context::SkMessage) |
//! | Find or configure a socket | [`Sock`](context::Sock), [`SocketCall`](context::SocketCall), [`TcpEvent`](context::TcpEvent) |
//!
//! ```ignore
//! #[tcx_ingress]
//! fn mirror(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
//!     // Byte 23 of an Ethernet frame with IPv4 is the protocol.
//!     if ctx.load::<u8>(23) == Ok(17) {
//!         let _ = ctx.clone_to(MIRROR.get(), Direction::Egress);
//!     }
//!     ctx.pass()
//! }
//! ```
//!
//! Some kernel functions work only in some of the programs that share a
//! context. The verifier then refuses the program and names the function.
//! [`raw`] has every helper of Linux, for those without a safe function here.
//!
//! The [hook examples](https://github.com/RawSocketLabs/rsl/blob/main/observability/ebpf/guide/hooks.md)
//! show which event context each program receives.

use core::marker::PhantomData;

use crate::Plain;

/// Five native words recognized by the loader's legacy map decoder.
#[repr(C)]
struct Declaration {
    /// Linux map type number.
    kind: u32,

    /// Key bytes.
    key: u32,

    /// Value bytes per slot.
    value: u32,

    /// Maximum entries or ring capacity in bytes.
    entries: u32,

    /// Linux creation flags.
    flags: u32,
}

/// Kernel hash map from `K` to `V`, for state kept between events.
///
/// Export one with [`map`]. Any [`Plain`] type can be a key or a value.
/// Keep both small enough for the verifier's 512-byte stack.
#[repr(transparent)]
pub struct HashMap<K, V>(Declaration, PhantomData<fn() -> (K, V)>);

impl<K: Plain, V: Plain> HashMap<K, V> {
    /// Declare a preallocated hash map holding up to `entries` keys.
    ///
    /// # Panics
    ///
    /// Keys and values must have a nonzero width representable as a Linux
    /// u32 and need at most the eight-byte alignment that the kernel gives
    /// them. The entry count must be nonzero.
    #[must_use]
    pub const fn new(entries: u32) -> Self {
        assert!(entries != 0);
        assert!(align_of::<K>() <= 8 && align_of::<V>() <= 8);
        Self(
            Declaration {
                kind: 1,
                key: width::<K>(),
                value: width::<V>(),
                entries,
                flags: 0,
            },
            PhantomData,
        )
    }
}

/// Nonzero size of a type as a Linux u32.
const fn width<T>() -> u32 {
    let size = size_of::<T>();
    assert!(size > 0 && size <= u32::MAX as usize);

    // The bounds above also apply during constant evaluation.
    #[allow(clippy::cast_possible_truncation)]
    let width = size as u32;
    width
}

/// Kernel ring carrying events of type `T` to a single userspace consumer.
/// A full ring drops new events and never overwrites old ones.
///
/// Export one with [`map`]. Use one event type per ring. For several kinds
/// of event use a struct with a tag field, or one ring each.
#[repr(transparent)]
pub struct Ring<T>(Declaration, PhantomData<fn() -> T>);

impl<T: Plain> Ring<T> {
    /// Declare a power-of-two capacity in bytes, a multiple of the target's
    /// page size. Each event also occupies an eight-byte header, and the
    /// kernel always keeps part of the ring free.
    ///
    /// # Panics
    ///
    /// The capacity must be a power of two with room for one event, and the
    /// event must have a nonzero size.
    #[must_use]
    pub const fn new(bytes: u32) -> Self {
        assert!(bytes.is_power_of_two());

        // Linux rounds each record up to eight bytes, header included, and
        // refuses one that would fill the ring completely.
        assert!(width::<T>() <= bytes.saturating_sub(16));
        Self(
            Declaration {
                kind: 27,
                key: 0,
                value: 0,
                entries: bytes,
                flags: 0,
            },
            PhantomData,
        )
    }
}

/// Per-CPU array of 64-bit counters, read-only from userspace.
#[repr(transparent)]
pub struct Counters(Declaration);

impl Counters {
    /// Declare one counter per possible CPU at each index.
    ///
    /// # Panics
    ///
    /// The number of entries must be nonzero.
    #[must_use]
    pub const fn new(entries: u32) -> Self {
        assert!(entries != 0);
        Self(Declaration {
            kind: 6,
            key: 4,
            value: 8,
            entries,
            flags: 1 << 3,
        })
    }
}

/// Linux stack trace map with a fixed maximum number of frames per key.
/// The host can read either format through `loader::StackTraces`.
/// The kernel limits depth using `kernel.perf_event_max_stack`.
#[repr(transparent)]
pub struct StackTrace<const DEPTH: usize>(Declaration);

impl<const DEPTH: usize> StackTrace<DEPTH> {
    /// Declare space for `entries` distinct call chains. Prefer powers
    /// of two. Collisions can still cause capture to return an error.
    ///
    /// # Panics
    ///
    /// Rejects zero depth, a value wider than u32 bytes, zero capacity
    /// and capacity above 2³¹.
    #[must_use]
    pub const fn new(entries: u32, format: crate::stack::Format) -> Self {
        assert!(entries != 0 && entries <= 1 << 31);
        assert!(DEPTH != 0 && DEPTH <= u32::MAX as usize / format.width());

        // The checked bound guarantees a Linux u32 value width.
        #[allow(clippy::cast_possible_truncation)]
        Self(Declaration {
            kind: 7,
            key: 4,
            value: (DEPTH * format.width()) as u32,
            entries,
            flags: format.flags(),
        })
    }
}

/// An eight-byte read-only thread selection for a producer. Export one
/// static initialized with [`ThreadFilter::disabled`], bind the global to
/// [`ThreadFilter::key`] on the host and call `is_current` **before** reading
/// the event context. A zero binding rejects every thread.
#[repr(transparent)]
pub struct ThreadFilter(u64);

impl ThreadFilter {
    /// Disable collection until a host sets the global.
    #[must_use]
    pub const fn disabled() -> Self {
        Self(0)
    }

    /// Construct the host binding from the TGID (process ID) and TID in
    /// Linux's **initial** PID namespace. Zero in either slot disables it.
    #[must_use]
    pub const fn key(process: u32, thread: u32) -> u64 {
        if process == 0 || thread == 0 {
            0
        } else {
            ((process as u64) << 32) | thread as u64
        }
    }

    /// Match both halves of the identity. Loading the global with a
    /// volatile read preserves the host override through optimization.
    #[must_use]
    #[inline]
    pub fn accepts(&self, identity: u64) -> bool {
        // SAFETY: A live filter contains one initialized, aligned word.
        let owner = unsafe { core::ptr::read_volatile(&raw const self.0) };
        owner != 0 && owner == identity
    }

    /// Is this invocation from the selected, nonzero thread?
    #[cfg(any(target_arch = "bpf", doc))]
    #[must_use]
    #[inline]
    pub fn is_current(&self) -> bool {
        self.accepts(pid_tgid())
    }
}

/// A read-only `u32` or `u64` which the host can set before loading.
/// Export one with [`global`].
///
/// A plain integer static would not do: the compiler knows its initializer
/// and may build that into the program, hiding the host's value.
#[repr(transparent)]
pub struct Global<T>(T);

impl<T: declarations::Scalar> Global<T> {
    /// The value to use when the host sets nothing.
    #[must_use]
    pub const fn new(default: T) -> Self {
        Self(default)
    }

    /// Read the value chosen for this load. It never changes afterwards.
    #[must_use]
    #[inline]
    pub fn get(&self) -> T {
        // SAFETY: The field is an initialized, aligned integer. The volatile
        // read keeps the host's value through optimization.
        unsafe { (&raw const self.0).read_volatile() }
    }
}

pub mod context;
mod declarations;
mod memory;
#[doc(inline)]
pub use crate::maps::Update;
#[doc(hidden)]
pub use context::finish;
#[doc(hidden)]
pub use declarations::{declare_global, declare_map, license_bytes, terminated};
#[doc(hidden)]
pub use memory::argument;
pub use memory::{Argument, KernelPtr, UserPtr};
#[doc(inline)]
pub use rsl_ebpf_macros::{
    cgroup_bind4, cgroup_bind6, cgroup_connect_unix, cgroup_connect4, cgroup_connect6, cgroup_dev,
    cgroup_egress, cgroup_getpeername_unix, cgroup_getpeername4, cgroup_getpeername6,
    cgroup_getsockname_unix, cgroup_getsockname4, cgroup_getsockname6, cgroup_getsockopt,
    cgroup_ingress, cgroup_post_bind4, cgroup_post_bind6, cgroup_recvmsg_unix, cgroup_recvmsg4,
    cgroup_recvmsg6, cgroup_sendmsg_unix, cgroup_sendmsg4, cgroup_sendmsg6, cgroup_setsockopt,
    cgroup_sock_create, cgroup_sock_release, cgroup_sysctl, fentry, fentry_multi, fexit,
    fexit_multi, flow_dissector, fmod_ret, fsession, fsession_multi, global, iter, kprobe,
    kprobe_multi, kprobe_session, kretprobe, kretprobe_multi, lirc_mode2, lsm, lsm_cgroup, lwt_in,
    lwt_out, lwt_seg6local, lwt_xmit, map, netfilter, netkit_peer, netkit_primary, perf_event,
    raw_tp, raw_tp_writable, sk_lookup, sk_msg, sk_reuseport, sk_reuseport_migrate,
    sk_skb_stream_parser, sk_skb_stream_verdict, sk_skb_verdict, socket, sockops, syscall,
    syscall_enter, syscall_exit, tc, tc_action, tcx_egress, tcx_ingress, tp_btf, tracepoint,
    uprobe, uprobe_multi, uprobe_session, uretprobe, uretprobe_multi, usdt, xdp, xdp_cpumap,
    xdp_devmap,
};
mod print;
pub mod raw;
pub mod x86_64;
#[doc(inline)]
pub use crate::{print, seq_print};
pub use print::Printable;
#[doc(hidden)]
pub use print::conversions;

// The host documentation lists the helpers. Nothing on the host can call them.
#[cfg(any(target_arch = "bpf", doc))]
mod address;
#[cfg(any(target_arch = "bpf", doc))]
mod current;
#[cfg(any(target_arch = "bpf", doc))]
mod flow;
#[cfg(any(target_arch = "bpf", doc))]
mod helpers;
#[cfg(any(target_arch = "bpf", doc))]
pub use address::Address;
#[cfg(any(target_arch = "bpf", doc))]
pub use current::{
    attach_cookie, boot_ns, cgroup_ancestor_id, cgroup_id, coarse_ns, command, cpu, gid, jiffies,
    monotonic_ns, pid_tgid, random, signal, signal_thread, tai_ns, task, uid,
};
#[cfg(any(target_arch = "bpf", doc))]
pub use flow::repeat;
#[cfg(any(target_arch = "bpf", doc))]
#[doc(hidden)]
pub use print::log;

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    #[test]
    fn thread_filter_requires_both_nonzero_ids() {
        let key = ThreadFilter::key(2, 3);
        assert_eq!(key, 0x0000_0002_0000_0003);
        assert_eq!(ThreadFilter::key(0, 3), 0);
        assert_eq!(ThreadFilter::key(2, 0), 0);
        assert_eq!(size_of::<ThreadFilter>(), size_of::<u64>());
        assert!(!ThreadFilter::disabled().accepts(0));
        assert!(!ThreadFilter::disabled().accepts(key));
        assert!(ThreadFilter(key).accepts(key));
        assert!(!ThreadFilter(key).accepts(ThreadFilter::key(2, 4)));
        assert!(!ThreadFilter(key).accepts(ThreadFilter::key(1, 3)));
    }

    #[test]
    fn declarations_are_five_native_words() {
        let hash = HashMap::<u32, u64>::new(16);
        assert_eq!(core::mem::size_of_val(&hash), 20);
        assert_eq!(
            (hash.0.kind, hash.0.key, hash.0.value, hash.0.entries),
            (1, 4, 8, 16)
        );
        assert_eq!(size_of::<Ring<u64>>(), 20);
        assert_eq!(size_of::<Counters>(), 20);
        let stacks = StackTrace::<12>::new(256, crate::stack::Format::BuildIds);
        assert_eq!(size_of_val(&stacks), 20);
        assert_eq!(
            (stacks.0.kind, stacks.0.key, stacks.0.value, stacks.0.flags),
            (7, 4, 384, 32)
        );
        assert_eq!(core::mem::offset_of!(Declaration, entries), 12);
        assert_eq!(core::mem::offset_of!(Declaration, flags), 16);
        let ring = Ring::<[u64; 2]>::new(4096);
        assert_eq!((ring.0.kind, ring.0.entries), (27, 4096));
        let array = Counters::new(3);
        assert_eq!((array.0.kind, array.0.value, array.0.flags), (6, 8, 8));
    }

    #[test]
    fn a_ring_accepts_only_events_that_linux_can_reserve() {
        assert_eq!(Ring::<[u8; 4080]>::new(4096).0.entries, 4096);
        assert!(std::panic::catch_unwind(|| Ring::<[u8; 4081]>::new(4096)).is_err());
        assert!(std::panic::catch_unwind(|| Ring::<u64>::new(4095)).is_err());
        assert!(std::panic::catch_unwind(|| Ring::<[u8; 0]>::new(4096)).is_err());
    }

    #[test]
    fn a_hash_needs_entries_and_nonzero_widths() {
        assert!(std::panic::catch_unwind(|| HashMap::<u64, u64>::new(0)).is_err());
        assert!(std::panic::catch_unwind(|| HashMap::<[u8; 0], u64>::new(1)).is_err());
        assert!(std::panic::catch_unwind(|| HashMap::<u64, [u8; 0]>::new(1)).is_err());
    }

    #[test]
    fn a_global_is_one_scalar_with_its_default() {
        assert_eq!(size_of::<Global<u32>>(), 4);
        assert_eq!(Global::new(7u64).get(), 7);
    }
}
