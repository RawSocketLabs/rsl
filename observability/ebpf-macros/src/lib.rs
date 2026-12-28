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
    /// More parameters than the call has fail to compile. So does an argument in
    /// the wrong place under the name that the kernel uses. Your own names are not
    /// checked, and the manual can differ: the `pathname` of `openat(2)` is
    /// `filename` in the kernel. See the event's `format` file in tracefs. The list
    /// of calls describes x86-64.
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
    ///
    /// ```ignore
    /// #[syscall_exit(execve)]
    /// fn leave(result: i64) {}
    /// ```
    ///
    /// The one parameter is the result, a negative error number on failure.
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
    /// The optional target is an event name such as `sys_enter`. Parameters
    /// work as for [`macro@fentry`].
    raw_tp => entry::RAW_TP;

    /// Run at a raw tracepoint whose arguments the verifier knows from BTF.
    /// The optional target is an event name such as `sys_enter`. Parameters
    /// work as for [`macro@fentry`].
    tp_btf => entry::TP_BTF;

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
    fentry => entry::FENTRY;

    /// Run when a kernel function returns, with its arguments and result.
    /// The result is the parameter after the last argument, so take all of
    /// them. Give it the width of the function's result, usually `i32`.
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
