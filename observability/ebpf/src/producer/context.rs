//! What an entry function receives and returns. Its attribute, such as
//! [`kprobe`](super::kprobe), determines the kind of context. The selected event and target ABI
//! still determine which offsets and registers can be read.

use core::marker::PhantomData;

/// Formatted tracepoint record (`tracepoint`).
pub enum TracePoint {}

/// Raw tracepoint argument slots (`raw_tp`).
pub enum RawTracePoint {}

/// Typed tracepoint argument slots (`tp_btf`).
pub enum BtfTracePoint {}

/// BTF function entry (`fentry`).
pub enum FEntry {}

/// BTF function exit (`fexit`).
pub enum FExit {}

/// Dynamic kernel function entry (`kprobe`).
pub enum KProbe {}

/// Dynamic kernel function return (`kretprobe`).
pub enum KRetProbe {}

/// Application function entry (`uprobe`).
pub enum UProbe {}

/// Application function return (`uretprobe`).
pub enum URetProbe {}

/// Application marker (`usdt`).
pub enum Usdt {}

/// Performance counter sample (`perf_event`).
pub enum PerfEvent {}

/// Socket filter on a fresh application socket (`socket`).
pub enum SocketFilter {}

/// Interface receive path before normal network processing (`xdp`).
pub enum Xdp {}

/// Interface ingress through a TCX link (`tcx/ingress`).
pub enum TcxIngress {}

/// Interface egress through a TCX link (`tcx/egress`).
pub enum TcxEgress {}

/// Ingress to sockets belonging to a cgroup (`cgroup_skb/ingress`).
pub enum CgroupIngress {}

/// Egress from sockets belonging to a cgroup (`cgroup_skb/egress`).
pub enum CgroupEgress {}

mod sealed {
    pub trait Sealed {}
}

/// A program family. It decides what an entry function returns.
pub trait Family: sealed::Sealed {
    /// `()` for a tracing program and [`Verdict`] for a packet program.
    type Return;

    /// The value the kernel receives.
    #[doc(hidden)]
    fn code(result: Self::Return) -> u32;
}

macro_rules! tracing {
    ($($kind:ident)*) => {$(
        impl sealed::Sealed for $kind {}
        impl Family for $kind {
            type Return = ();

            #[inline]
            fn code((): ()) -> u32 {
                0
            }
        }
    )*};
}

tracing!(TracePoint RawTracePoint BtfTracePoint FEntry FExit KProbe KRetProbe);
tracing!(UProbe URetProbe Usdt PerfEvent);

macro_rules! packets {
    ($($kind:ident)*) => {$(
        impl sealed::Sealed for $kind {}
        impl Family for $kind {
            type Return = Verdict<$kind>;

            #[inline]
            fn code(result: Verdict<$kind>) -> u32 {
                result.code
            }
        }
    )*};
}

packets!(SocketFilter Xdp TcxIngress TcxEgress CgroupIngress CgroupEgress);

/// Convert an entry function's result, for the attribute macros.
#[inline]
pub fn finish<Kind: Family>(result: Kind::Return) -> u32 {
    Kind::code(result)
}

/// What a packet program tells the kernel to do with this packet.
///
/// Get one from `ctx.pass()`. The numbers differ between families, and zero
/// discards the packet in some of them, so a verdict belongs to one family:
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

impl<Kind> Verdict<Kind> {
    /// Use a kernel return code that has no named method here, such as
    /// `XDP_DROP`. The verifier checks the range for some families only.
    #[inline]
    pub const fn from_code(code: u32) -> Self {
        Self {
            code,
            kind: PhantomData,
        }
    }
}

/// A borrowed kernel invocation. Safe code cannot construct one or
/// change its family. Raw pointers remain subject to the event contract.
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

arguments!(RawTracePoint BtfTracePoint FEntry FExit);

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
        }
    )*};
}

registers!(KProbe KRetProbe UProbe URetProbe Usdt);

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

#[cfg(any(target_arch = "bpf", doc))]
impl Context<'_, Usdt> {
    /// One-based site number for an RSL USDT group.
    #[inline]
    #[must_use]
    pub fn cookie(&self) -> u64 {
        // SAFETY: This is the unmodified live uprobe context.
        unsafe { super::attach_cookie(self.as_ptr()) }
    }
}

// The pointer type erases alignment at the raw entry boundary. The
// kernel requires a single aligned 32-bit context load for these fields.
#[allow(clippy::cast_ptr_alignment)]
#[inline]
unsafe fn packet_word(ctx: *const u8, index: usize) -> u32 {
    // SAFETY: The caller supplies a live aligned context and a valid
    // u32 field index for this family.
    unsafe { ctx.cast::<u32>().add(index).read_volatile() }
}

// A socket filter, a classifier and a cgroup skb program all receive
// the Linux __sk_buff ABI. Only their continuation values differ.
macro_rules! skb {
    ($kind:ident, $decision:expr, $description:literal) => {
        impl Context<'_, $kind> {
            /// Number of bytes in this socket buffer at this hook.
            /// Header inclusion depends on the layer and direction.
            #[inline]
            #[must_use]
            pub fn packet_len(&self) -> u32 {
                // SAFETY: A live __sk_buff context starts with an aligned
                // four-byte len field. No direct packet pointer escapes.
                unsafe { packet_word(self.as_ptr(), 0) }
            }

            #[doc = $description]
            #[inline]
            pub const fn pass(&self) -> Verdict<$kind> {
                Verdict::from_code($decision)
            }
        }
    };
}

skb!(
    SocketFilter,
    u32::MAX,
    "Accept the complete datagram without truncation."
);
skb!(
    TcxIngress,
    u32::MAX,
    "Return `TCX_NEXT` to continue through the ingress chain."
);
skb!(
    TcxEgress,
    u32::MAX,
    "Return `TCX_NEXT` to continue through the egress chain."
);
skb!(CgroupIngress, 1, "Allow the incoming packet.");
skb!(
    CgroupEgress,
    1,
    "Allow the outgoing packet without marking congestion."
);

impl Context<'_, Xdp> {
    /// Index of the receiving interface in the packet's network namespace.
    #[inline]
    #[must_use]
    pub fn ingress_ifindex(&self) -> u32 {
        // SAFETY: The fourth aligned u32 in the xdp_md context is
        // ingress_ifindex, following data, data_end and data_meta.
        unsafe { packet_word(self.as_ptr(), 3) }
    }

    /// Return `XDP_PASS` to continue through the network stack.
    #[inline]
    pub const fn pass(&self) -> Verdict<Xdp> {
        Verdict::from_code(2)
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
