//! Program entries: one safe Rust function inside one exported BPF symbol.

use proc_macro2::{Span, TokenStream as Tokens};
use quote::{format_ident, quote, quote_spanned};
use syn::ext::IdentExt;
use syn::spanned::Spanned;
use syn::{
    AttrStyle, Attribute, Error, FnArg, ItemFn, Pat, PatType, ReturnType, Safety, Signature, Type,
};

use crate::export::on_bpf;
use crate::syscalls::Call;
use crate::target::{Resolved, Target};

/// Where an entry's parameters after the `Context` come from.
#[derive(Clone, Copy)]
enum Arguments {
    /// 64-bit slots of the context.
    Slots {
        /// Index of the slot with the first argument.
        first: usize,

        /// Most arguments that any event of the family can have.
        most: usize,
    },

    /// None, because of this.
    Unavailable(&'static str),
}

/// Slots of a traced kernel function or raw tracepoint, twelve at most.
const FUNCTION: Arguments = Arguments::Slots { first: 0, most: 12 };

/// The same slots and then the result.
const RETURNED: Arguments = Arguments::Slots { first: 0, most: 13 };

/// Slots of a system call's tracepoint, after its common fields and number.
const fn syscall(most: usize) -> Arguments {
    Arguments::Slots { first: 2, most }
}

/// Registers hold the arguments and depend on the observed machine.
const REGISTERS: Arguments = Arguments::Unavailable("read its registers with ctx.x86_register(…)");

/// One program family, as the loader and the runtime crate spell it.
pub(crate) struct Family {
    /// Attribute name.
    name: &'static str,

    /// ELF section, or the part of it before the target's name.
    section: &'static str,

    /// Marker type in `rsl_ebpf::producer::context`.
    kind: &'static str,

    /// Accepted target.
    target: Target,

    /// Source of further parameters.
    arguments: Arguments,

    /// Does the result decide what happens to a packet?
    packet: bool,
}

const fn family(
    name: &'static str,
    section: &'static str,
    kind: &'static str,
    target: Target,
    arguments: Arguments,
) -> Family {
    Family {
        name,
        section,
        kind,
        target,
        arguments,
        packet: false,
    }
}

const fn packet(name: &'static str, section: &'static str, kind: &'static str) -> Family {
    Family {
        packet: true,
        ..family(
            name,
            section,
            kind,
            Target::Host,
            Arguments::Unavailable("read the packet through it"),
        )
    }
}

pub(crate) const TRACEPOINT: Family = family(
    "tracepoint",
    "tracepoint",
    "TracePoint",
    Target::Event,
    Arguments::Unavailable(
        "each event has its own fields. For a system call use syscall_enter or syscall_exit",
    ),
);
pub(crate) const SYSCALL_ENTER: Family = family(
    "syscall_enter",
    "tracepoint/syscalls/sys_enter_",
    "TracePoint",
    Target::Syscall,
    syscall(6),
);
pub(crate) const SYSCALL_EXIT: Family = family(
    "syscall_exit",
    "tracepoint/syscalls/sys_exit_",
    "TracePoint",
    Target::Syscall,
    syscall(1),
);
pub(crate) const RAW_TP: Family =
    family("raw_tp", "raw_tp", "RawTracePoint", Target::Name, FUNCTION);
pub(crate) const TP_BTF: Family =
    family("tp_btf", "tp_btf", "BtfTracePoint", Target::Name, FUNCTION);
pub(crate) const FENTRY: Family = family("fentry", "fentry", "FEntry", Target::Name, FUNCTION);
pub(crate) const FEXIT: Family = family("fexit", "fexit", "FExit", Target::Name, RETURNED);
pub(crate) const KPROBE: Family = family("kprobe", "kprobe", "KProbe", Target::Name, REGISTERS);
pub(crate) const KRETPROBE: Family = family(
    "kretprobe",
    "kretprobe",
    "KRetProbe",
    Target::Name,
    REGISTERS,
);
pub(crate) const UPROBE: Family = family("uprobe", "uprobe", "UProbe", Target::Host, REGISTERS);
pub(crate) const URETPROBE: Family = family(
    "uretprobe",
    "uretprobe",
    "URetProbe",
    Target::Host,
    REGISTERS,
);
pub(crate) const USDT: Family = family("usdt", "usdt", "Usdt", Target::Host, REGISTERS);
pub(crate) const PERF_EVENT: Family = family(
    "perf_event",
    "perf_event",
    "PerfEvent",
    Target::Host,
    Arguments::Unavailable("a sample has no arguments"),
);
pub(crate) const SOCKET: Family = packet("socket", "socket", "SocketFilter");
pub(crate) const XDP: Family = packet("xdp", "xdp", "Xdp");
pub(crate) const TCX_INGRESS: Family = packet("tcx_ingress", "tcx/ingress", "TcxIngress");
pub(crate) const TCX_EGRESS: Family = packet("tcx_egress", "tcx/egress", "TcxEgress");
pub(crate) const CGROUP_INGRESS: Family =
    packet("cgroup_ingress", "cgroup_skb/ingress", "CgroupIngress");
pub(crate) const CGROUP_EGRESS: Family =
    packet("cgroup_egress", "cgroup_skb/egress", "CgroupEgress");

impl Family {
    /// Section name of an entry with this target.
    fn section(&self, target: Option<&Resolved>) -> String {
        match target {
            None => self.section.into(),
            Some(Resolved { name, .. }) if self.section.ends_with('_') => {
                format!("{}{name}", self.section)
            }
            Some(Resolved { name, .. }) => format!("{}/{name}", self.section),
        }
    }
}

/// What the function's parameters receive, in order.
struct Parameters<'a> {
    /// Does it start with a `Context`?
    context: bool,

    /// One argument of the event for each of the others.
    arguments: Vec<&'a PatType>,
}

/// A macro sees names and not types, so a context has to be called one.
fn is_context(ty: &Type) -> bool {
    match ty {
        // A type passed through another macro arrives in a group.
        Type::Group(group) => is_context(&group.elem),
        Type::Paren(paren) => is_context(&paren.elem),
        Type::Path(path) => {
            let last = path.path.segments.last();
            last.is_some_and(|segment| segment.ident == "Context")
        }
        _ => false,
    }
}

/// Assign the parameters, refusing any that the event cannot fill.
fn parameters<'a>(
    family: &Family,
    call: Option<Call>,
    signature: &'a Signature,
) -> syn::Result<Parameters<'a>> {
    let name = family.name;
    let mut arguments = Vec::new();
    for input in &signature.inputs {
        let FnArg::Typed(typed) = input else {
            let reason = format!("#[{name}] expects a function and not a method");
            return Err(Error::new_spanned(input, reason));
        };
        let conditional = |attribute: &&Attribute| attribute.path().is_ident("cfg");
        if let Some(attribute) = typed.attrs.iter().find(conditional) {
            let reason = "a parameter cannot be conditional: put #[cfg] on the function";
            return Err(Error::new_spanned(attribute, reason));
        }
        arguments.push(typed);
    }
    let context = arguments.first().is_some_and(|first| is_context(&first.ty));
    if context {
        arguments.remove(0);
    }
    let Some(first) = arguments.first() else {
        return Ok(Parameters { context, arguments });
    };

    let most = match family.arguments {
        Arguments::Slots { most, .. } => most,
        Arguments::Unavailable(instead) => {
            let reason = format!(
                "#[{name}] takes one parameter of a type spelled Context<{}>: {instead}",
                family.kind
            );
            return Err(Error::new_spanned(first, reason));
        }
    };

    // The result of a call is not one of its named arguments.
    let known = call.filter(|_| most > 1).map(|call| call.arguments);
    let most = known.map_or(most, <[_]>::len);
    if let Some(extra) = arguments.get(most) {
        let reason = match known {
            Some(known) => format!("this system call has only {}", list(known)),
            None if most == 1 => format!("#[{name}] has only the result of the call"),
            None => format!("#[{name}] has at most {most} arguments"),
        };
        return Err(Error::new_spanned(extra, reason));
    }
    for (index, argument) in arguments.iter().enumerate() {
        let Pat::Ident(pattern) = &*argument.pat else {
            continue;
        };
        let written = pattern.ident.unraw().to_string();
        let written = written.trim_start_matches('_');
        let Some(known) = known.filter(|known| known.contains(&written)) else {
            continue;
        };
        if known[index] != written {
            let reason = format!(
                "arguments are matched by position and this one is `{}`: the call has {}",
                known[index],
                list(known)
            );
            return Err(Error::new_spanned(&pattern.ident, reason));
        }
    }
    Ok(Parameters { context, arguments })
}

/// Arguments as an error message shows them.
fn list(names: &[&str]) -> String {
    if names.is_empty() {
        "no arguments".into()
    } else {
        format!("({})", names.join(", "))
    }
}

/// An entry is called by the kernel, so nothing in its signature may need
/// a caller's promise or a caller's type.
fn check(family: &Family, signature: &Signature) -> syn::Result<()> {
    let name = family.name;
    let plain = signature.constness.is_none()
        && signature.asyncness.is_none()
        && matches!(signature.safety, Safety::Default)
        && signature.abi.is_none()
        && signature.variadic.is_none()
        && signature.generics.params.is_empty()
        && signature.generics.where_clause.is_none();
    if !plain {
        return Err(Error::new_spanned(
            signature,
            format!("#[{name}] expects an ordinary safe function: the macro adds the kernel ABI"),
        ));
    }

    // Passing a packet and dropping it have different values in each
    // family, so neither a bare number nor an omitted result is accepted.
    match (&signature.output, family.packet) {
        (ReturnType::Default, true) => Err(Error::new_spanned(
            signature,
            format!(
                "#[{name}] decides what happens to the packet: return Verdict<{}>, for example ctx.pass()",
                family.kind
            ),
        )),
        (ReturnType::Type(..), false) => Err(Error::new_spanned(
            &signature.output,
            format!("#[{name}] only observes: return nothing"),
        )),
        _ => Ok(()),
    }
}

pub(crate) fn expand(family: &Family, target: Tokens, item: Tokens) -> syn::Result<Tokens> {
    let target = family.target.resolve(family.name, target)?;
    let section = family.section(target.as_ref());
    let function = syn::parse2::<ItemFn>(item).map_err(|error| {
        let reason = format!("#[{}] expects a function: {error}", family.name);
        Error::new(error.span(), reason)
    })?;
    check(family, &function.sig)?;
    let call = target.and_then(|target| target.call);
    let Parameters { context, arguments } = parameters(family, call, &function.sig)?;

    let name = &function.sig.ident;
    let kind = format_ident!("{}", family.kind, span = Span::call_site());
    let context = context.then(|| {
        quote! {
            // SAFETY: The kernel calls this symbol with a live context of
            // the family its section declares.
            unsafe {
                rsl_ebpf::producer::context::Context::<
                    rsl_ebpf::producer::context::#kind
                >::from_raw(&__rsl_context)
            },
        }
    });
    let first = match family.arguments {
        Arguments::Slots { first, .. } => first,
        Arguments::Unavailable(_) => 0,
    };
    let arguments = arguments.iter().enumerate().map(|(index, argument)| {
        let slot = first + index;

        // Point an error about the type at the parameter. The names and
        // lints stay those of generated code.
        let span = Span::call_site().located_at(argument.ty.span());
        quote_spanned! {span=>
            // SAFETY: The context is live and this family has slots.
            unsafe { rsl_ebpf::producer::argument(__rsl_context, #slot) },
        }
    });

    // Documentation also describes the exported symbol. Inner comments stay
    // inside the function, the only place where they are allowed.
    let outer = function.attrs.iter().filter(|attribute| {
        attribute.path().is_ident("doc") && matches!(attribute.style, AttrStyle::Outer)
    });
    let inline = (!function
        .attrs
        .iter()
        .any(|attribute| attribute.path().is_ident("inline")))
    .then(|| quote!(#[inline(always)]));

    // The user's function keeps its own signature and gains no unsafe
    // privileges from the entry around it.
    Ok(on_bpf(
        family.name,
        &quote! {
            #(#outer)*
            #[doc = "\n\n# Safety\n\nOnly the kernel calls this, with the context of the declared family."]
            #[unsafe(no_mangle)]
            #[unsafe(link_section = #section)]
            pub unsafe extern "C" fn #name(__rsl_context: *const u8) -> u32 {
                #inline
                #function
                rsl_ebpf::producer::finish::<rsl_ebpf::producer::context::#kind>(
                    #name(#context #(#arguments)*)
                )
            }
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_carry_the_target_in_the_shape_of_each_family() {
        for (family, target, expected) in [
            (
                &TRACEPOINT,
                quote!(sched::sched_switch),
                "tracepoint/sched/sched_switch",
            ),
            (&TRACEPOINT, Tokens::new(), "tracepoint"),
            (
                &SYSCALL_ENTER,
                quote!(uname),
                "tracepoint/syscalls/sys_enter_newuname",
            ),
            (
                &SYSCALL_EXIT,
                quote!(execve),
                "tracepoint/syscalls/sys_exit_execve",
            ),
            (&KPROBE, quote!(tcp_v4_connect), "kprobe/tcp_v4_connect"),
            // The slash in these sections is a direction and not a target.
            (&TCX_INGRESS, Tokens::new(), "tcx/ingress"),
            (&CGROUP_EGRESS, Tokens::new(), "cgroup_skb/egress"),
        ] {
            let target = family.target.resolve(family.name, target).unwrap();
            assert_eq!(family.section(target.as_ref()), expected);
        }
    }

    #[test]
    fn the_context_argument_is_optional_and_the_body_stays_safe() {
        let without = expand(
            &KPROBE,
            Tokens::new(),
            quote!(
                fn a() {}
            ),
        )
        .unwrap();
        assert!(!without.to_string().contains("from_raw"));
        let with = expand(
            &KPROBE,
            Tokens::new(),
            quote!(
                fn a(ctx: Context<KProbe>) {}
            ),
        )
        .unwrap();

        // The attribute and never the argument selects the family. A
        // mismatched argument then fails to compile.
        assert!(with.to_string().contains("context :: KProbe > :: from_raw"));
        assert!(with.to_string().contains("fn a (ctx : Context < KProbe >)"));
    }

    #[test]
    fn an_entry_name_cannot_shadow_the_context() {
        // The entry's own function is in scope where the context is read,
        // so a parameter called `raw` would resolve to this function.
        let item = quote!(
            fn raw(ctx: Context<KProbe>) {}
        );
        let source = expand(&KPROBE, Tokens::new(), item).unwrap().to_string();
        assert!(source.contains("from_raw (& __rsl_context)"), "{source}");
    }

    #[test]
    fn an_explicit_inline_attribute_replaces_the_default() {
        let source = |item| {
            expand(&KPROBE, Tokens::new(), item)
                .unwrap()
                .to_string()
                .replace(' ', "")
        };
        assert!(
            source(quote!(
                fn a() {}
            ))
            .contains("inline(always)")
        );
        let never = source(quote!(
            #[inline(never)]
            fn a() {}
        ));
        assert!(!never.contains("inline(always)"));
    }

    #[test]
    fn only_packet_families_return_a_verdict() {
        let error = expand(
            &KPROBE,
            Tokens::new(),
            quote!(
                fn a() -> u32 {
                    0
                }
            ),
        )
        .unwrap_err();
        assert!(error.to_string().contains("return nothing"), "{error}");
        let error = expand(
            &XDP,
            Tokens::new(),
            quote!(
                fn a() {}
            ),
        )
        .unwrap_err();
        assert!(error.to_string().contains("Verdict<Xdp>"), "{error}");
    }

    #[test]
    fn signatures_the_kernel_cannot_call_are_rejected() {
        for (item, reason) in [
            (
                quote!(
                    unsafe fn a() {}
                ),
                "ordinary safe function",
            ),
            (
                quote!(
                    async fn a() {}
                ),
                "ordinary safe function",
            ),
            (
                quote!(
                    const fn a() {}
                ),
                "ordinary safe function",
            ),
            (
                quote!(
                    extern "C" fn a() {}
                ),
                "ordinary safe function",
            ),
            (
                quote!(
                    fn a<T>() {}
                ),
                "ordinary safe function",
            ),
            (
                quote!(
                    fn a(x: u32) {}
                ),
                "spelled Context<KProbe>: read its registers",
            ),
            (
                quote!(
                    fn a(&self) {}
                ),
                "not a method",
            ),
            (
                quote!(
                    static A: u32 = 0;
                ),
                "expects a function",
            ),
        ] {
            let error = expand(&KPROBE, Tokens::new(), item).unwrap_err();
            assert!(error.to_string().contains(reason), "{error}");
        }
    }

    fn source(family: &Family, target: Tokens, item: Tokens) -> Result<String, String> {
        expand(family, target, item)
            .map(|tokens| tokens.to_string().replace(' ', ""))
            .map_err(|error| error.to_string())
    }

    #[test]
    fn parameters_read_consecutive_slots_after_an_optional_context() {
        let item = quote!(
            fn a(filename: UserPtr<u8>, _: u64) {}
        );
        let code = source(&SYSCALL_ENTER, quote!(execve), item).unwrap();
        assert!(code.contains("argument(__rsl_context,2usize)"), "{code}");
        assert!(code.contains("argument(__rsl_context,3usize)"), "{code}");
        assert!(!code.contains("from_raw"), "{code}");
        let item = quote!(
            fn a(ctx: context::Context<FEntry>, sock: u64) {}
        );
        let code = source(&FENTRY, quote!(tcp_sendmsg), item).unwrap();
        assert!(code.contains("from_raw"), "{code}");
        assert!(code.contains("argument(__rsl_context,0usize)"), "{code}");
    }

    #[test]
    fn a_known_argument_name_must_stand_in_its_own_place() {
        for good in [
            quote!(
                fn a(filename: u64, argv: u64, envp: u64) {}
            ),
            // Any other name is a free choice.
            quote!(
                fn a(path: u64, _argv: u64) {}
            ),
        ] {
            source(&SYSCALL_ENTER, quote!(execve), good).unwrap();
        }
        for (bad, reason) in [
            (
                quote!(
                    fn a(argv: u64) {}
                ),
                "this one is `filename`: the call has (filename, argv, envp)",
            ),
            (
                quote!(
                    fn a(_: u64, _envp: u64) {}
                ),
                "this one is `argv`",
            ),
            (
                quote!(
                    fn a(_: u64, _: u64, _: u64, _: u64) {}
                ),
                "has only (filename, argv, envp)",
            ),
        ] {
            let error = source(&SYSCALL_ENTER, quote!(execve), bad).unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
        let item = quote!(
            fn a(x: u64) {}
        );
        let error = source(&SYSCALL_ENTER, quote!(getpid), item).unwrap_err();
        assert!(error.contains("no arguments"), "{error}");
    }

    #[test]
    fn a_call_returns_one_value_under_any_name() {
        // The name of an argument is no clue here.
        let item = quote!(
            fn a(argv: i64) {}
        );
        source(&SYSCALL_EXIT, quote!(execve), item).unwrap();
        let item = quote!(
            fn a(x: i64, y: i64) {}
        );
        let error = source(&SYSCALL_EXIT, quote!(execve), item).unwrap_err();
        assert!(error.contains("only the result"), "{error}");
    }
}
