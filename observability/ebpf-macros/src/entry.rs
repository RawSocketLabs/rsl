//! Program entries: one safe Rust function inside one exported BPF symbol.

use proc_macro2::{Span, TokenStream as Tokens};
use quote::{format_ident, quote};
use syn::{AttrStyle, Error, FnArg, ItemFn, LitStr, ReturnType, Safety, Signature};

use crate::export::on_bpf;

/// What an attribute's optional string can name.
#[derive(Clone, Copy)]
enum Target {
    /// `"category/event"`.
    Event,

    /// One name without a slash.
    Name,

    /// Only the host can choose, from its own runtime inputs.
    Host,
}

/// One program family, as the loader and the runtime crate spell it.
pub(crate) struct Family {
    /// Attribute name.
    name: &'static str,

    /// ELF section, or its prefix when the attribute has a target.
    section: &'static str,

    /// Marker type in `rsl_ebpf::producer::context`.
    kind: &'static str,

    /// Accepted target.
    target: Target,

    /// Does the result decide what happens to a packet?
    packet: bool,
}

const fn family(
    name: &'static str,
    section: &'static str,
    kind: &'static str,
    target: Target,
) -> Family {
    Family {
        name,
        section,
        kind,
        target,
        packet: false,
    }
}

const fn packet(name: &'static str, section: &'static str, kind: &'static str) -> Family {
    Family {
        packet: true,
        ..family(name, section, kind, Target::Host)
    }
}

pub(crate) const TRACEPOINT: Family =
    family("tracepoint", "tracepoint", "TracePoint", Target::Event);
pub(crate) const RAW_TP: Family = family("raw_tp", "raw_tp", "RawTracePoint", Target::Name);
pub(crate) const TP_BTF: Family = family("tp_btf", "tp_btf", "BtfTracePoint", Target::Name);
pub(crate) const FENTRY: Family = family("fentry", "fentry", "FEntry", Target::Name);
pub(crate) const FEXIT: Family = family("fexit", "fexit", "FExit", Target::Name);
pub(crate) const KPROBE: Family = family("kprobe", "kprobe", "KProbe", Target::Name);
pub(crate) const KRETPROBE: Family = family("kretprobe", "kretprobe", "KRetProbe", Target::Name);
pub(crate) const UPROBE: Family = family("uprobe", "uprobe", "UProbe", Target::Host);
pub(crate) const URETPROBE: Family = family("uretprobe", "uretprobe", "URetProbe", Target::Host);
pub(crate) const USDT: Family = family("usdt", "usdt", "Usdt", Target::Host);
pub(crate) const PERF_EVENT: Family = family("perf_event", "perf_event", "PerfEvent", Target::Host);
pub(crate) const SOCKET: Family = packet("socket", "socket", "SocketFilter");
pub(crate) const XDP: Family = packet("xdp", "xdp", "Xdp");
pub(crate) const TCX_INGRESS: Family = packet("tcx_ingress", "tcx/ingress", "TcxIngress");
pub(crate) const TCX_EGRESS: Family = packet("tcx_egress", "tcx/egress", "TcxEgress");
pub(crate) const CGROUP_INGRESS: Family =
    packet("cgroup_ingress", "cgroup_skb/ingress", "CgroupIngress");
pub(crate) const CGROUP_EGRESS: Family =
    packet("cgroup_egress", "cgroup_skb/egress", "CgroupEgress");

impl Family {
    /// Build the section name, checking the target's shape while its
    /// source position is still known.
    fn section(&self, target: Tokens) -> syn::Result<String> {
        if target.is_empty() {
            return Ok(self.section.into());
        }
        let name = self.name;
        let (parts, shape) = match self.target {
            Target::Event => (2, "\"category/event\""),
            Target::Name => (1, "\"name\""),
            Target::Host => {
                return Err(Error::new_spanned(
                    target,
                    format!("#[{name}] takes no target: the host selects it when attaching"),
                ));
            }
        };
        let expected = format!("#[{name}] expects a target like {shape}");
        let literal =
            syn::parse2::<LitStr>(target).map_err(|error| Error::new(error.span(), &expected))?;
        let value = literal.value();
        let valid = value.split('/').count() == parts
            && value
                .split('/')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_graphic()));
        if !valid {
            return Err(Error::new(literal.span(), expected));
        }
        Ok(format!("{}/{value}", self.section))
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
    let context = match signature.inputs.first() {
        None => true,
        Some(FnArg::Typed(_)) => signature.inputs.len() == 1,
        Some(FnArg::Receiver(_)) => false,
    };
    if !context {
        return Err(Error::new_spanned(
            &signature.inputs,
            format!("#[{name}] expects no arguments or a single Context"),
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
    let section = family.section(target)?;
    let function = syn::parse2::<ItemFn>(item).map_err(|error| {
        let reason = format!("#[{}] expects a function: {error}", family.name);
        Error::new(error.span(), reason)
    })?;
    check(family, &function.sig)?;

    let name = &function.sig.ident;
    let kind = format_ident!("{}", family.kind, span = Span::call_site());
    let context = (!function.sig.inputs.is_empty()).then(|| {
        quote! {
            // SAFETY: The kernel calls this symbol with a live context of
            // the family its section declares.
            unsafe {
                rsl_ebpf::producer::context::Context::<
                    rsl_ebpf::producer::context::#kind
                >::from_raw(&__rsl_context)
            }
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
                rsl_ebpf::producer::finish::<rsl_ebpf::producer::context::#kind>(#name(#context))
            }
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(family: &Family, target: Tokens) -> Result<String, String> {
        family.section(target).map_err(|error| error.to_string())
    }

    #[test]
    fn sections_carry_the_target_in_the_shape_of_each_family() {
        let event = quote!("syscalls/sys_enter_getpid");
        assert_eq!(
            section(&TRACEPOINT, event).unwrap(),
            "tracepoint/syscalls/sys_enter_getpid"
        );
        assert_eq!(section(&TRACEPOINT, Tokens::new()).unwrap(), "tracepoint");
        assert_eq!(
            section(&KPROBE, quote!("tcp_v4_connect.isra.0")).unwrap(),
            "kprobe/tcp_v4_connect.isra.0"
        );

        // The slash in these sections is a direction and not a target.
        assert_eq!(section(&TCX_INGRESS, Tokens::new()).unwrap(), "tcx/ingress");
        assert_eq!(
            section(&CGROUP_EGRESS, Tokens::new()).unwrap(),
            "cgroup_skb/egress"
        );
    }

    #[test]
    fn a_malformed_target_names_the_expected_shape() {
        for bad in [
            quote!("sys_enter_getpid"),
            quote!("syscalls/"),
            quote!("/sys_enter_getpid"),
            quote!("a/b/c"),
            quote!("sys calls/enter"),
            quote!(""),
            quote!(syscalls),
            quote!("a/b", "c/d"),
        ] {
            let error = section(&TRACEPOINT, bad).unwrap_err();
            assert_eq!(
                error,
                "#[tracepoint] expects a target like \"category/event\""
            );
        }
        let error = section(&FENTRY, quote!("vfs/read")).unwrap_err();
        assert_eq!(error, "#[fentry] expects a target like \"name\"");
        let error = section(&XDP, quote!("eth0")).unwrap_err();
        assert!(error.contains("takes no target"));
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
                    fn a(x: u32, y: u32) {}
                ),
                "a single Context",
            ),
            (
                quote!(
                    fn a(&self) {}
                ),
                "a single Context",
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
}
