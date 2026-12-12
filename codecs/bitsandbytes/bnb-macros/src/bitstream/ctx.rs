//! The `ctx` grammar: declared parameters, passed arguments, the `…Ctx` struct's name and
//! literals, and the scan that tells whether an encode body reads a parameter.

use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::{Ident, Token, Type, Visibility};

/// A declared context parameter `name: Ty` from `ctx(name: Ty, …)`.
pub(super) struct CtxParam {
    /// Parameter name exposed by the generated context.
    pub(super) name: Ident,

    /// Declared type carried by this parameter.
    pub(super) ty: Type,
}

impl Parse for CtxParam {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let name: Ident = input.parse()?;
        input.parse::<Token![:]>()?;
        let ty: Type = input.parse()?;
        Ok(CtxParam { name, ty })
    }
}

/// A context argument, either shorthand `name` or an alias `name = source`.
#[derive(Clone)]
pub(super) struct CtxArg {
    /// Destination field in the nested context.
    pub(super) name: Ident,

    /// Enclosing binding whose value supplies the argument.
    pub(super) source: Ident,
}

impl Parse for CtxArg {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let name: Ident = input.parse()?;
        let source = if input.peek(Token![=]) {
            input.parse::<Token![=]>()?;
            input.parse()?
        } else {
            name.clone()
        };
        Ok(Self { name, source })
    }
}

/// The generated context-struct name for a type/ident — `Foo` ⇒ `FooCtx`.
pub(super) fn ctx_struct_ident(name: &Ident) -> Ident {
    format_ident!("{}Ctx", name)
}

/// The `…Ctx` struct a `ctx(...)` type's front-end emits beside it, with its positional
/// `new`: one field per declared parameter, as visible as the type. `None` for a type that
/// declares no context.
pub(super) fn ctx_struct_def(
    vis: &Visibility,
    name: &Ident,
    ctx: &[(Ident, Type)],
) -> Option<TokenStream2> {
    if ctx.is_empty() {
        return None;
    }
    let ctx_name = ctx_struct_ident(name);
    let decls = ctx.iter().map(|(n, t)| {
        let doc = format!("The `{n}` context parameter.");
        quote!(#[doc = #doc] #vis #n: #t)
    });
    let params = ctx.iter().map(|(n, t)| quote!(#n: #t));
    let names = ctx.iter().map(|(n, _)| n);
    Some(quote! {
        #[derive(Clone)]
        #[doc = "Context for the matching `#[bin(ctx(...))]` type — pass it to `decode_with`."]
        #vis struct #ctx_name { #(#decls),* }
        impl #ctx_name {
            #[doc = "Construct the context positionally, in declaration order."]
            #vis fn new(#(#params),*) -> Self {
                Self { #(#names),* }
            }
        }
    })
}

/// The context-struct **type** for a field/element type — appends `Ctx` to the
/// last path segment so `m::Value` ⇒ `m::ValueCtx`. Seen through a `macro_rules!` type
/// fragment ([`crate::ungroup`]).
pub(super) fn ctx_struct_ty(ty: &Type) -> syn::Result<TokenStream2> {
    if let Type::Path(p) = crate::ungroup(ty) {
        let mut path = p.path.clone();
        if let Some(last) = path.segments.last_mut() {
            last.ident = ctx_struct_ident(&last.ident);
            last.arguments = syn::PathArguments::None;
            return Ok(quote!(#path));
        }
    }
    Err(syn::Error::new_spanned(
        ty,
        "a `ctx`-parameterized field must have a path type (so its `…Ctx` struct can be named)",
    ))
}

/// The context-struct literal for a `ctx { a, b }` pass, resolving each name:
/// on encode a parent **field** becomes `name: self.name`, anything else (the
/// parent's own ctx param, already a local) stays shorthand `name`. On decode all
/// names are locals, so all stay shorthand.
pub(super) fn ctx_literal(
    ctx_ty: &TokenStream2,
    names: &[CtxArg],
    field_set: Option<&[&Ident]>,
) -> TokenStream2 {
    let inits = names.iter().map(|arg| {
        let n = &arg.name;
        let source = &arg.source;
        match field_set {
            Some(fields) if fields.contains(&source) => quote!(#n: self.#source),
            _ if n == source => quote!(#n),
            _ => quote!(#n: #source),
        }
    });
    quote!(#ctx_ty { #(#inits),* })
}

/// `ctx { … }` literal for a **variant** encode arm. A name that is a stored sibling is
/// a match-bound `&FieldTy`, so it is dereferenced (`*n`); a `temp` local or an enum
/// `ctx` parameter is already a value (`n`). (The struct dual, [`ctx_literal`], uses
/// `self.n` for stored fields instead.)
pub(super) fn ctx_literal_variant(
    ctx_ty: &TokenStream2,
    names: &[CtxArg],
    stored: &[&Ident],
) -> TokenStream2 {
    let inits = names.iter().map(|arg| {
        let n = &arg.name;
        let source = &arg.source;
        if stored.contains(&source) {
            quote!(#n: *#source)
        } else if n == source {
            quote!(#n)
        } else {
            quote!(#n: #source)
        }
    });
    quote!(#ctx_ty { #(#inits),* })
}

/// Look only at user-supplied expressions and forwarded arguments. Generated
/// sink methods and codec names cannot read a caller's context.
pub(super) fn write_reads_ctx(
    br: &super::field::FieldBr,
    names: &[&Ident],
    stored: &[&Ident],
) -> bool {
    let mentions = |expr: &syn::Expr| tokens_mention(quote!(#expr), names);
    if br.pad_before.iter().chain(&br.pad_after).any(mentions) {
        return true;
    }
    if br.restore_position || br.ignore || br.br_calc.is_some() {
        return false;
    }
    br.calc
        .iter()
        .filter(|_| br.temp)
        .chain(&br.bw_map)
        .chain(&br.write_with)
        .any(mentions)
        || br
            .ctx
            .iter()
            .flatten()
            .any(|arg| names.contains(&&arg.source) && !stored.contains(&&arg.source))
}

/// Scan a user expression, keeping opaque macro arguments conservative.
fn tokens_mention(ts: TokenStream2, names: &[&Ident]) -> bool {
    let tokens: Vec<_> = ts.into_iter().collect();
    let punct = |index, ch| matches!(tokens.get(index), Some(proc_macro2::TokenTree::Punct(p)) if p.as_char() == ch);
    tokens.iter().enumerate().any(|(index, tt)| match tt {
        // In `ChildCtx { target: source }`, only the source can read parent context.
        // Keep path prefixes (`name::...`) and shorthand fields as references.
        proc_macro2::TokenTree::Ident(id) => {
            // A single dot selects a member. The upper bound of `..n` can read n.
            let member = index > 0 && punct(index - 1, '.') && !(index > 1 && punct(index - 2, '.'));
            !member && (!punct(index + 1, ':') || punct(index + 2, ':')) && names.contains(&id)
        }
        proc_macro2::TokenTree::Group(g) => {
            if index > 0 && matches!(&tokens[index - 1], proc_macro2::TokenTree::Punct(p) if p.as_char() == '!') {
                // Macro argument syntax is opaque: `n: Type` can still expand to a read of n.
                tokens_mention_any(g.stream(), names)
            } else {
                tokens_mention(g.stream(), names)
            }
        },
        _ => false,
    })
}

/// Conservative reference scan for opaque macro arguments, including nested groups.
fn tokens_mention_any(ts: TokenStream2, names: &[&Ident]) -> bool {
    ts.into_iter().any(|tt| match tt {
        proc_macro2::TokenTree::Ident(id) => names.contains(&&id),
        proc_macro2::TokenTree::Group(g) => tokens_mention_any(g.stream(), names),
        _ => false,
    })
}
