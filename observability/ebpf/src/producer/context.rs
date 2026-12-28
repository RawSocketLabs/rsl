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
