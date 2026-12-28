//! Invocation-scoped context types for [`crate::program!`]. A section
//! determines the kind of context. The selected event and target ABI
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
    #[cfg(target_arch = "bpf")]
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

#[cfg(target_arch = "bpf")]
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
            #[must_use]
            pub const fn pass(&self) -> u32 {
                $decision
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
    #[must_use]
    pub const fn pass(&self) -> u32 {
        2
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
        assert_eq!(xdp.pass(), 2);
        let socket = context::<SocketFilter>(&raw);
        assert_eq!(socket.packet_len(), 72);
        assert_eq!(socket.pass(), u32::MAX);
        assert_eq!(context::<TcxIngress>(&raw).pass(), u32::MAX);
        assert_eq!(context::<TcxEgress>(&raw).pass(), u32::MAX);
        assert_eq!(context::<CgroupIngress>(&raw).pass(), 1);
        assert_eq!(context::<CgroupEgress>(&raw).pass(), 1);
    }
}
