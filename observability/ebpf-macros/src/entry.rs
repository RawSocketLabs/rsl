//! Program entries: one safe Rust function inside one exported BPF symbol.

use proc_macro2::{Span, TokenStream as Tokens, TokenTree};
use quote::{format_ident, quote, quote_spanned};
use syn::ext::IdentExt;
use syn::spanned::Spanned;
use syn::{
    AttrStyle, Attribute, Error, FnArg, ItemFn, ItemStatic, Pat, PatType, ReturnType, Safety,
    Signature, Type,
};

use crate::export::{distinct, on_bpf};
use crate::structure;
use crate::syscalls::Call;
use crate::target::{Resolved, Target};

/// How the kernel stores the arguments of a family.
#[derive(Clone, Copy)]
enum Layout {
    /// 64 bits for each on every processor.
    Wide,

    /// Room for 64 bits for each, of which a narrower one uses the first.
    Padded,

    /// As many bits for each as an address has. With 32 bits, the first one
    /// is this many bytes into the context.
    Long(usize),
}

/// Where an entry's parameters after the `Context` come from.
#[derive(Clone, Copy)]
enum Arguments {
    /// 64-bit slots of the context.
    Slots {
        /// Index of the slot with the first argument.
        first: usize,

        /// Most arguments that any event of the family can have.
        most: usize,

        /// What a slot has.
        layout: Layout,
    },

    /// None, because of this.
    Unavailable(&'static str),
}

/// What the function has to return.
#[derive(Clone, Copy)]
enum Output {
    /// Nothing, because the kernel ignores the result.
    Nothing,

    /// Nothing, or a value. The compiler checks its type.
    Optional,

    /// A value of this type, for example this one.
    Required(&'static str, &'static str),
}

/// One program family, as the loader and the runtime crate spell it.
#[derive(Clone, Copy)]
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

    /// Permitted results.
    output: Output,

    /// Word that selects a variant of the family, if it has one, and the
    /// suffix that this gives to the section.
    option: Option<(&'static str, &'static str)>,

    /// The attribute also declares statics, whose members are the functions.
    structures: bool,
}

/// A family that observes, whose place the host selects.
pub(crate) const fn family(
    name: &'static str,
    section: &'static str,
    kind: &'static str,
) -> Family {
    Family {
        name,
        section,
        kind,
        target: Target::Host,
        arguments: Arguments::Unavailable("it has the rest"),
        output: Output::Nothing,
        option: None,
        structures: false,
    }
}

impl Family {
    /// The attribute can name what to attach to.
    pub(crate) const fn names(self, target: Target) -> Self {
        Self { target, ..self }
    }

    /// Parameters read the context's 64-bit slots, starting with `first`.
    pub(crate) const fn slots(self, first: usize, most: usize) -> Self {
        Self {
            arguments: Arguments::Slots {
                first,
                most,
                layout: Layout::Wide,
            },
            ..self
        }
    }

    /// Like [`slots`](Self::slots), but a narrow argument has the first bytes
    /// of its slot, on big-endian processors too.
    pub(crate) const fn padded_slots(self, first: usize, most: usize) -> Self {
        Self {
            arguments: Arguments::Slots {
                first,
                most,
                layout: Layout::Padded,
            },
            ..self
        }
    }

    /// Like [`slots`](Self::slots), but a 32-bit kernel has 32-bit slots,
    /// which start `narrow` bytes into the context.
    pub(crate) const fn long_slots(self, first: usize, most: usize, narrow: usize) -> Self {
        Self {
            arguments: Arguments::Slots {
                first,
                most,
                layout: Layout::Long(narrow),
            },
            ..self
        }
    }

    /// Parameters are not possible, and this helps instead.
    pub(crate) const fn without(self, instead: &'static str) -> Self {
        Self {
            arguments: Arguments::Unavailable(instead),
            ..self
        }
    }

    /// The start of a C function, whose registers hold the arguments.
    pub(crate) const fn called(self) -> Self {
        self.without("read its arguments with ctx.argument(…)")
    }

    /// The return of a C function, whose result is in a register.
    pub(crate) const fn returned(self) -> Self {
        self.without("read the result with ctx.result()")
    }

    /// The start and the return of a C function.
    pub(crate) const fn both(self) -> Self {
        self.without("read its arguments with ctx.argument(…) and the result with ctx.result()")
    }

    /// A marker, whose arguments are where its note says.
    pub(crate) const fn marked(self) -> Self {
        self.without(
            "read its registers with the method for the processor, such as ctx.x86_register(…)",
        )
    }

    /// The function has to decide something with a `Verdict`.
    pub(crate) const fn decides(self, example: &'static str) -> Self {
        Self {
            output: Output::Required("", example),
            ..self
        }
    }

    /// The function has to return this type.
    pub(crate) const fn returns(self, ty: &'static str, example: &'static str) -> Self {
        Self {
            output: Output::Required(ty, example),
            ..self
        }
    }

    /// The function can return something.
    pub(crate) const fn can_return(self) -> Self {
        Self {
            output: Output::Optional,
            ..self
        }
    }

    /// The word `sleepable` lets the program wait.
    pub(crate) const fn sleeps(self) -> Self {
        Self {
            option: Some(("sleepable", ".s")),
            ..self
        }
    }

    /// The word `frags` accepts packets in several fragments.
    pub(crate) const fn fragments(self) -> Self {
        Self {
            option: Some(("frags", ".frags")),
            ..self
        }
    }

    /// The attribute also accepts a static that fills in a kernel structure.
    pub(crate) const fn fills_structures(self) -> Self {
        Self {
            structures: true,
            ..self
        }
    }

    /// Section name of an entry with this target.
    fn section(&self, target: Option<&Resolved>, suffix: &str) -> String {
        // The suffix belongs to the program type, before any slash.
        let split = self.section.find('/').unwrap_or(self.section.len());
        let (head, rest) = self.section.split_at(split);
        match target {
            None => format!("{head}{suffix}{rest}"),
            Some(Resolved { name, .. }) if self.section.ends_with('_') => {
                format!("{head}{suffix}{rest}{name}")
            }
            Some(Resolved { name, .. }) => format!("{head}{suffix}{rest}/{name}"),
        }
    }

    /// How an error message writes a result type, where the empty name
    /// stands for this family's `Verdict`.
    fn spelled(&self, ty: &str) -> String {
        if ty.is_empty() {
            format!("Verdict<{}>", self.kind)
        } else {
            ty.into()
        }
    }

    /// Take the option off the end of an attribute's arguments. Returns the
    /// target and the suffix for the section.
    fn option(&self, arguments: Tokens) -> syn::Result<(Tokens, &'static str)> {
        let mut tokens: Vec<_> = arguments.into_iter().collect();
        let comma = |token: &TokenTree| matches!(token, TokenTree::Punct(p) if p.as_char() == ',');
        if tokens.len() > 1 && tokens.last().is_some_and(comma) {
            tokens.pop();
        }

        // No target contains a comma, so a word after one is an option.
        let known = |word: &proc_macro2::Ident| word == "sleepable" || word == "frags";
        let (word, target) = match tokens.as_slice() {
            [TokenTree::Ident(word)] if known(word) => (word, &[][..]),
            [target @ .., before, TokenTree::Ident(word)] if comma(before) => {
                if target.is_empty() {
                    let reason = "expected a target before the comma";
                    return Err(Error::new_spanned(before, reason));
                }
                (word, target)
            }
            _ => return Ok((tokens.into_iter().collect(), "")),
        };
        match self.option {
            Some((name, suffix)) if word == name => Ok((target.iter().cloned().collect(), suffix)),
            option => {
                let known = option.map_or("it has none".into(), |(name, _)| {
                    format!("it has only `{name}`")
                });
                let reason = format!("#[{}] has no option `{word}`: {known}", self.name);
                Err(Error::new_spanned(word, reason))
            }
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

/// The parameters of a function that is not a method.
pub(crate) fn typed<'a>(name: &str, signature: &'a Signature) -> syn::Result<Vec<&'a PatType>> {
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
    Ok(arguments)
}

/// Assign the parameters, refusing any that the event cannot fill.
fn parameters<'a>(
    family: &Family,
    call: Option<Call>,
    signature: &'a Signature,
) -> syn::Result<Parameters<'a>> {
    let name = family.name;
    let mut arguments = typed(name, signature)?;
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
pub(crate) fn ordinary(name: &str, signature: &Signature) -> syn::Result<()> {
    let plain = signature.constness.is_none()
        && signature.asyncness.is_none()
        && matches!(signature.safety, Safety::Default)
        && signature.abi.is_none()
        && signature.variadic.is_none()
        && signature.generics.params.is_empty()
        && signature.generics.where_clause.is_none();
    if plain {
        Ok(())
    } else {
        Err(Error::new_spanned(
            signature,
            format!("#[{name}] expects an ordinary safe function: the macro adds the kernel ABI"),
        ))
    }
}

/// The result has to be one that the family uses.
fn check(family: &Family, signature: &Signature) -> syn::Result<()> {
    let name = family.name;
    ordinary(name, signature)?;

    // Allowing something and refusing it have different values in each
    // family, so an omitted result is not accepted where it matters.
    match (&signature.output, family.output) {
        (ReturnType::Default, Output::Required(ty, example)) => {
            let ty = family.spelled(ty);
            let reason =
                format!("#[{name}] decides what happens: return {ty}, for example {example}");
            Err(Error::new_spanned(signature, reason))
        }
        (ReturnType::Type(..), Output::Nothing) => Err(Error::new_spanned(
            &signature.output,
            format!("#[{name}] only observes: return nothing"),
        )),
        _ => Ok(()),
    }
}

/// Documentation also describes the exported symbol. Inner comments stay
/// inside the function, the only place where they are allowed.
pub(crate) fn documentation(attributes: &[Attribute]) -> impl Iterator<Item = &Attribute> {
    attributes.iter().filter(|attribute| {
        attribute.path().is_ident("doc") && matches!(attribute.style, AttrStyle::Outer)
    })
}

pub(crate) fn expand(family: &Family, arguments: Tokens, item: Tokens) -> syn::Result<Tokens> {
    if family.structures && syn::parse2::<ItemStatic>(item.clone()).is_ok() {
        return structure::expand(family.name, arguments, item);
    }
    let (target, suffix) = family.option(arguments)?;
    let target = family.target.resolve(family.name, target)?;
    let section = family.section(target.as_ref(), suffix);
    let function = syn::parse2::<ItemFn>(item).map_err(|error| {
        let reason = format!("#[{}] expects a function: {error}", family.name);
        Error::new(error.span(), reason)
    })?;
    check(family, &function.sig)?;
    let call = target.and_then(|target| target.call);
    let Parameters { context, arguments } = parameters(family, call, &function.sig)?;

    let name = &function.sig.ident;
    distinct(name, &section)?;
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
    let (first, layout) = match family.arguments {
        Arguments::Slots { first, layout, .. } => (first, layout),
        Arguments::Unavailable(_) => (0, Layout::Wide),
    };
    let arguments = arguments.iter().enumerate().map(|(index, argument)| {
        let slot = first + index;

        // Point an error about the type at the parameter. The names and
        // lints stay those of generated code.
        let span = Span::call_site().located_at(argument.ty.span());
        let read = match layout {
            Layout::Wide => quote_spanned!(span=> argument(__rsl_context, #slot)),
            Layout::Padded => quote_spanned!(span=> padded_argument(__rsl_context, #slot)),
            Layout::Long(narrow) => {
                let narrow = narrow + 4 * index;
                quote_spanned!(span=> long_argument(__rsl_context, #slot, #narrow))
            }
        };
        quote_spanned! {span=>
            // SAFETY: The context is live and this family has such slots.
            unsafe { rsl_ebpf::producer::#read },
        }
    });

    let outer = documentation(&function.attrs);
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
            pub unsafe extern "C" fn #name(
                __rsl_context: *const <
                    rsl_ebpf::producer::context::#kind as rsl_ebpf::producer::context::Family
                >::Raw,
            ) -> u64 {
                #inline
                #function
                let __rsl_context: *const u8 = __rsl_context.cast();
                rsl_ebpf::producer::finish::<rsl_ebpf::producer::context::#kind, _>(
                    #name(#context #(#arguments)*)
                )
            }
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FAMILIES;

    fn find(name: &str) -> Family {
        *FAMILIES.iter().find(|family| family.name == name).unwrap()
    }

    #[test]
    fn sections_carry_the_target_in_the_shape_of_each_family() {
        for (family, target, expected) in [
            (
                &find("tracepoint"),
                quote!(sched::sched_switch),
                "tracepoint/sched/sched_switch",
            ),
            (&find("tracepoint"), Tokens::new(), "tracepoint"),
            (
                &find("syscall_enter"),
                quote!(uname),
                "tracepoint/syscalls/sys_enter_newuname",
            ),
            (
                &find("syscall_exit"),
                quote!(execve),
                "tracepoint/syscalls/sys_exit_execve",
            ),
            (
                &find("kprobe"),
                quote!(tcp_v4_connect),
                "kprobe/tcp_v4_connect",
            ),
            // The slash in these sections is a direction and not a target.
            (&find("tcx_ingress"), Tokens::new(), "tcx/ingress"),
            (&find("cgroup_egress"), Tokens::new(), "cgroup_skb/egress"),
        ] {
            let target = family.target.resolve(family.name, target).unwrap();
            assert_eq!(family.section(target.as_ref(), ""), expected);
        }
    }

    #[test]
    fn an_option_marks_the_program_type_and_stands_after_the_target() {
        let item = quote!(
            fn a() {}
        );
        for (name, arguments, expected) in [
            ("fentry", quote!(vfs_read, sleepable), "fentry.s/vfs_read"),
            ("fentry", quote!(sleepable), "fentry.s"),
            ("fentry", quote!(vfs_read, sleepable,), "fentry.s/vfs_read"),
            ("uprobe_multi", quote!(sleepable), "uprobe.multi.s"),
            (
                "syscall_enter",
                quote!(close, sleepable),
                "tracepoint.s/syscalls/sys_enter_close",
            ),
        ] {
            let code = source(&find(name), arguments, item.clone()).unwrap();
            assert!(
                code.contains(&format!("link_section=\"{expected}\"")),
                "{code}"
            );
        }
        let packet = quote!(
            fn a() -> Verdict<Xdp> {}
        );
        let code = source(&find("xdp_devmap"), quote!(frags), packet).unwrap();
        assert!(code.contains("\"xdp.frags/devmap\""), "{code}");
        for (name, arguments, reason) in [
            ("kprobe", quote!(sleepable), "has no option `sleepable`"),
            ("fentry", quote!(vfs_read, frags), "has no option `frags`"),
            (
                "fentry",
                quote!(vfs_read, quick),
                "no option `quick`: it has only `sleepable`",
            ),
            ("fentry", quote!(, sleepable), "a target before the comma"),
            ("fentry", quote!(a, b, sleepable), "expected a target like"),
        ] {
            let error = source(&find(name), arguments, item.clone()).unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
    }

    #[test]
    fn every_attribute_has_a_name_and_a_section_of_its_own() {
        for (index, family) in FAMILIES.iter().enumerate() {
            for other in &FAMILIES[..index] {
                assert_ne!(family.name, other.name);
                assert_ne!(family.section, other.section);
            }
        }
    }

    #[test]
    fn the_context_argument_is_optional_and_the_body_stays_safe() {
        let without = expand(
            &find("kprobe"),
            Tokens::new(),
            quote!(
                fn a() {}
            ),
        )
        .unwrap();
        assert!(!without.to_string().contains("from_raw"));
        let with = expand(
            &find("kprobe"),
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
        let source = expand(&find("kprobe"), Tokens::new(), item)
            .unwrap()
            .to_string();
        assert!(source.contains("from_raw (& __rsl_context)"), "{source}");
    }

    #[test]
    fn an_explicit_inline_attribute_replaces_the_default() {
        let source = |item| {
            expand(&find("kprobe"), Tokens::new(), item)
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
            &find("kprobe"),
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
            &find("xdp"),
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
                "spelled Context<KProbe>: read its arguments",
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
            let error = expand(&find("kprobe"), Tokens::new(), item).unwrap_err();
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
        let code = source(&find("syscall_enter"), quote!(execve), item).unwrap();
        assert!(
            code.contains("long_argument(__rsl_context,2usize,12usize)"),
            "{code}"
        );
        assert!(
            code.contains("long_argument(__rsl_context,3usize,16usize)"),
            "{code}"
        );
        assert!(!code.contains("from_raw"), "{code}");
        let item = quote!(
            fn a(ctx: context::Context<FEntry>, sock: u64) {}
        );
        let code = source(&find("fentry"), quote!(tcp_sendmsg), item).unwrap();
        assert!(code.contains("from_raw"), "{code}");
        assert!(code.contains("argument(__rsl_context,0usize)"), "{code}");
    }

    #[test]
    fn each_family_reads_arguments_where_linux_stores_them() {
        let item = || {
            quote!(
                fn a(first: u32, second: u64) {}
            )
        };
        for (family, target, expected) in [
            (
                "iter",
                quote!(task),
                [
                    "producer::padded_argument(__rsl_context,1usize)",
                    "producer::padded_argument(__rsl_context,2usize)",
                ],
            ),
            (
                "fentry",
                quote!(tcp_sendmsg),
                [
                    "producer::argument(__rsl_context,0usize)",
                    "producer::argument(__rsl_context,1usize)",
                ],
            ),
        ] {
            let code = source(&find(family), target, item()).unwrap();
            for read in expected {
                assert!(code.contains(read), "{read}: {code}");
            }
        }

        // The state and the packet follow each other without a header.
        let packet = quote!(
            fn a(state: u64, packet: u64) -> Verdict<Netfilter> {}
        );
        let code = source(&find("netfilter"), Tokens::new(), packet).unwrap();
        for read in ["0usize,0usize", "1usize,4usize"] {
            let read = format!("long_argument(__rsl_context,{read})");
            assert!(code.contains(&read), "{read}: {code}");
        }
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
            source(&find("syscall_enter"), quote!(execve), good).unwrap();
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
            let error = source(&find("syscall_enter"), quote!(execve), bad).unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
        let item = quote!(
            fn a(x: u64) {}
        );
        let error = source(&find("syscall_enter"), quote!(getpid), item).unwrap_err();
        assert!(error.contains("no arguments"), "{error}");
    }

    #[test]
    fn a_call_returns_one_value_under_any_name() {
        // The name of an argument is no clue here.
        let item = quote!(
            fn a(argv: i64) {}
        );
        source(&find("syscall_exit"), quote!(execve), item).unwrap();
        let item = quote!(
            fn a(x: i64, y: i64) {}
        );
        let error = source(&find("syscall_exit"), quote!(execve), item).unwrap_err();
        assert!(error.contains("only the result"), "{error}");
    }
}
