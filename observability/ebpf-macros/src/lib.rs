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
mod syscalls;
mod target;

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
    ($($(#[$doc:meta])* $name:ident => $family:expr;)*) => {$(
        $(#[$doc])*
        #[proc_macro_attribute]
        pub fn $name(target: TokenStream, item: TokenStream) -> TokenStream {
            finish(entry::expand(&$family, target.into(), item.into()))
        }
    )*};
}

families! {
    /// Run when a system call starts.
    ///
    /// ```ignore
    /// #[syscall_enter(execve)]
    /// fn enter() {
    ///     let _ = CALLS.increment(0);
    /// }
    /// ```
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
    syscall_enter => entry::SYSCALL_ENTER;

    /// Run when a system call returns. See [`macro@syscall_enter`] for its name.
    /// Calls that do not return, such as `exit_group`, never run it.
    syscall_exit => entry::SYSCALL_EXIT;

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
    tracepoint => entry::TRACEPOINT;

    /// Run at a raw tracepoint, before the kernel formats a record.
    /// The optional target is an event name such as `sys_enter`.
    raw_tp => entry::RAW_TP;

    /// Run at a raw tracepoint whose arguments the verifier knows from BTF.
    /// The optional target is an event name such as `sys_enter`.
    tp_btf => entry::TP_BTF;

    /// Run when a kernel function is entered, with typed arguments.
    ///
    /// ```ignore
    /// #[fentry(tcp_v4_connect)]
    /// fn connect() {
    ///     let _ = CALLS.increment(0);
    /// }
    /// ```
    ///
    /// Omit the name when the host chooses the function.
    fentry => entry::FENTRY;

    /// Run when a kernel function returns, with its arguments and result.
    /// The optional target is the function's name, as for [`macro@fentry`].
    fexit => entry::FEXIT;

    /// Run when a kernel function is entered, with its registers.
    /// The optional target is the function's name, as for [`macro@fentry`].
    kprobe => entry::KPROBE;

    /// Run when a kernel function returns, with its registers.
    /// The optional target is the function's name, as for [`macro@fentry`].
    kretprobe => entry::KRETPROBE;

    /// Run when an application function is entered. The host selects the
    /// executable and function, so this attribute takes no target.
    uprobe => entry::UPROBE;

    /// Run when an application function returns. The host selects the
    /// executable and function, so this attribute takes no target.
    uretprobe => entry::URETPROBE;

    /// Run at an application's USDT marker. The host selects the marker,
    /// so this attribute takes no target.
    usdt => entry::USDT;

    /// Run on a performance counter sample. The host selects the counter
    /// and rate, so this attribute takes no target.
    perf_event => entry::PERF_EVENT;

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
    socket => entry::SOCKET;

    /// Run on packets as an interface receives them. Return a `Verdict<Xdp>`.
    xdp => entry::XDP;

    /// Run on packets entering an interface. Return a `Verdict<TcxIngress>`.
    tcx_ingress => entry::TCX_INGRESS;

    /// Run on packets leaving an interface. Return a `Verdict<TcxEgress>`.
    tcx_egress => entry::TCX_EGRESS;

    /// Run on packets delivered to a cgroup's sockets. Return a `Verdict<CgroupIngress>`.
    cgroup_ingress => entry::CGROUP_INGRESS;

    /// Run on packets sent by a cgroup's sockets. Return a `Verdict<CgroupEgress>`.
    cgroup_egress => entry::CGROUP_EGRESS;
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
