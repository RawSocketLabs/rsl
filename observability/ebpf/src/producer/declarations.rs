//! Declarative BPF exports. The macros expand in the producer crate.
//! Keep raw exports available for specialized ABIs and hand-written objects.

use super::{Counters, HashMap, Ring, StackTrace, ThreadFilter};

/// Internal bound on the set of supported five-word map definitions.
pub trait Declaration {}

impl Declaration for Ring {}
impl Declaration for Counters {}
impl<const K: usize, const V: usize> Declaration for HashMap<K, V> {}
impl<const DEPTH: usize> Declaration for StackTrace<DEPTH> {}

/// Restrict the map macro to declarations recognized by this crate.
pub const fn declare_map<T: Declaration>(value: T) -> T {
    value
}

/// Only initialized, immutable words that admit every bit pattern.
pub trait Configuration {}

impl Configuration for u32 {}
impl Configuration for u64 {}
impl Configuration for ThreadFilter {}

/// Reject exports whose validity could be broken by a scalar override.
pub const fn declare_global<T: Configuration>(value: T) -> T {
    value
}

/// Append a single NUL to an inline license string.
///
/// # Panics
///
/// Requires 1–127 bytes without NULs and room for exactly one terminator.
#[must_use]
pub const fn license_bytes<const N: usize>(text: &str) -> [u8; N] {
    assert!(N >= 2 && N <= 128 && N == text.len() + 1);
    let mut bytes = [0; N];
    let mut i = 0;
    while i < text.len() {
        let byte = text.as_bytes()[i];
        assert!(byte != 0);
        bytes[i] = byte;
        i += 1;
    }
    bytes
}

/// Declare this BPF object's license exactly once, for example
/// `rsl_ebpf::license!("GPL");`. Pass the license applicable to the
/// producer without a terminator. The macro adds one NUL at compile time.
#[macro_export]
macro_rules! license {
    ($text:literal) => {
        #[cfg(not(target_arch = "bpf"))]
        compile_error!("license! exports a BPF object symbol and needs a BPF target");
        #[cfg(target_arch = "bpf")]
        #[unsafe(no_mangle)]
        #[unsafe(link_section = "license")]
        static LICENSE: [u8; $text.len() + 1] = $crate::producer::license_bytes($text);
    };
}

/// Export one supported map. For example,
/// `rsl_ebpf::map!(static CALLS: Counters = Counters::new(1));`.
/// Keep names unique across the complete BPF object.
#[macro_export]
macro_rules! map {
    (static $name:ident: $ty:ty = $initial:expr $(;)?) => {
        #[cfg(not(target_arch = "bpf"))]
        compile_error!("map! exports a BPF object symbol and needs a BPF target");
        #[cfg(target_arch = "bpf")]
        #[unsafe(no_mangle)]
        #[unsafe(link_section = "maps")]
        static $name: $ty = $crate::producer::declare_map($initial);
    };
}

/// Export a read-only `u32`, `u64` or [`crate::producer::ThreadFilter`].
/// A host override can contain any bit pattern. Use a volatile read
/// when reading its value so optimization cannot discard a host override.
/// A [`crate::producer::ThreadFilter`] already does this.
#[macro_export]
macro_rules! global {
    (static $name:ident: $ty:ty = $initial:expr $(;)?) => {
        #[cfg(not(target_arch = "bpf"))]
        compile_error!("global! exports a BPF object symbol and needs a BPF target");
        #[cfg(target_arch = "bpf")]
        #[unsafe(no_mangle)]
        static $name: $ty = $crate::producer::declare_global::<$ty>($initial);
    };
}

/// Export a BPF entry using a typed [`crate::producer::context::Context`].
/// Write `rsl_ebpf::program!(tracepoint fn count(ctx) { 0 });` for a
/// minimal entry. Use an underscore-prefixed name for an unused context.
/// The family selects the ELF section. Supply the target explicitly
/// on the host. The body returns the hook's u32 result.
///
/// Supported tracing families are `tracepoint`, `raw_tp`, `tp_btf`,
/// `fentry`, `fexit`, `kprobe`, `kretprobe`, `uprobe`, `uretprobe`,
/// `usdt` and `perf_event`. The macro adds no panic handler or license.
/// Use one unique name for every entry, global and map.
///
/// Packet families are `socket`, `xdp`, `tcx_ingress`, `tcx_egress`,
/// `cgroup_ingress` and `cgroup_egress`. Return `ctx.pass()` to continue
/// delivery. A zero result can discard a packet on these hooks.
#[macro_export]
macro_rules! program {
    (@kind tracepoint) => { $crate::producer::context::TracePoint };
    (@kind raw_tp) => { $crate::producer::context::RawTracePoint };
    (@kind tp_btf) => { $crate::producer::context::BtfTracePoint };
    (@kind fentry) => { $crate::producer::context::FEntry };
    (@kind fexit) => { $crate::producer::context::FExit };
    (@kind kprobe) => { $crate::producer::context::KProbe };
    (@kind kretprobe) => { $crate::producer::context::KRetProbe };
    (@kind uprobe) => { $crate::producer::context::UProbe };
    (@kind uretprobe) => { $crate::producer::context::URetProbe };
    (@kind usdt) => { $crate::producer::context::Usdt };
    (@kind perf_event) => { $crate::producer::context::PerfEvent };
    (@kind socket) => { $crate::producer::context::SocketFilter };
    (@kind xdp) => { $crate::producer::context::Xdp };
    (@kind tcx_ingress) => { $crate::producer::context::TcxIngress };
    (@kind tcx_egress) => { $crate::producer::context::TcxEgress };
    (@kind cgroup_ingress) => { $crate::producer::context::CgroupIngress };
    (@kind cgroup_egress) => { $crate::producer::context::CgroupEgress };
    (@section tcx_ingress) => { "tcx/ingress" };
    (@section tcx_egress) => { "tcx/egress" };
    (@section cgroup_ingress) => { "cgroup_skb/ingress" };
    (@section cgroup_egress) => { "cgroup_skb/egress" };
    (@section $family:ident) => { stringify!($family) };
    (@kind $other:ident) => {
        compile_error!(concat!("unsupported RSL program family: ", stringify!($other)))
    };
    ($family:ident fn $name:ident($ctx:ident) $body:block) => {
        #[cfg(not(target_arch = "bpf"))]
        compile_error!("program! needs a BPF target");
        #[cfg(target_arch = "bpf")]
        #[doc = "Kernel entry point.\n\n# Safety\nPass the original live context matching the declared program family."]
        #[unsafe(no_mangle)]
        #[unsafe(link_section = $crate::program!(@section $family))]
        pub unsafe extern "C" fn $name(raw: *const u8) -> u32 {
            // The caller's body has no implicit unsafe privileges, even in
            // crates that allow unsafe operations inside unsafe functions.
            #[inline]
            fn __rsl_entry_body(
                $ctx: $crate::producer::context::Context<'_, $crate::program!(@kind $family)>,
            ) -> u32 $body

            // SAFETY: The kernel dispatches a context of the declared family.
            __rsl_entry_body(unsafe { $crate::producer::context::Context::from_raw(&raw) })
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_license_is_terminated_once() {
        const LICENSE: [u8; 4] = license_bytes("GPL");
        assert_eq!(&LICENSE, b"GPL\0");
    }

    #[test]
    #[should_panic(expected = "byte != 0")]
    fn interior_license_nul_is_invalid() {
        let _ = license_bytes::<5>("a\0bc");
    }
}
