//! Statics the loader reads from the object: maps and globals.

use proc_macro2::TokenStream as Tokens;
use quote::quote;
use syn::{Error, ItemStatic, StaticMutability};

/// Parse an immutable static under an attribute that takes no arguments.
pub(crate) fn declaration(name: &str, arguments: Tokens, item: Tokens) -> syn::Result<ItemStatic> {
    if !arguments.is_empty() {
        return Err(Error::new_spanned(
            arguments,
            format!("#[{name}] takes no arguments"),
        ));
    }
    let item = syn::parse2::<ItemStatic>(item).map_err(|error| {
        Error::new(
            error.span(),
            format!("#[{name}] expects a static such as `static NAME: Type = Type::new(…);`"),
        )
    })?;
    if let StaticMutability::Mut(keyword) = &item.mutability {
        return Err(Error::new_spanned(
            keyword,
            format!("#[{name}] needs an immutable static: only the kernel or the host changes it"),
        ));
    }
    Ok(item)
}

/// The two halves of every export: a clear error on the wrong target, and
/// the item on the right one.
pub(crate) fn on_bpf(name: &str, item: &Tokens) -> Tokens {
    let message = format!("#[{name}] exports a BPF object symbol and needs a BPF target");
    quote! {
        #[cfg(not(target_arch = "bpf"))]
        ::core::compile_error!(#message);
        #[cfg(target_arch = "bpf")]
        #item
    }
}

pub(crate) fn map(arguments: Tokens, item: Tokens) -> syn::Result<Tokens> {
    let ItemStatic {
        attrs,
        vis,
        ident,
        ty,
        expr,
        ..
    } = declaration("map", arguments, item)?;
    let record = format!("__rsl_fields_{ident}");
    let conditions = attrs.iter().filter(|a| a.path().is_ident("cfg"));
    Ok(on_bpf(
        "map",
        &quote! {
            #(#attrs)*
            #[unsafe(no_mangle)]
            #[unsafe(link_section = "maps")]
            #vis static #ident: #ty = rsl_ebpf::producer::declare_map::<#ty>(#expr);

            #(#conditions)*
            #[cfg(target_arch = "bpf")]
            const _: () = {
                #[unsafe(export_name = #record)]
                #[unsafe(link_section = "maps.fields")]
                static FIELDS: [u32; rsl_ebpf::producer::field_words::<#ty>()] =
                    rsl_ebpf::producer::field_record::<#ty, _>();
            };
        },
    ))
}

pub(crate) fn global(arguments: Tokens, item: Tokens) -> syn::Result<Tokens> {
    let ItemStatic {
        attrs,
        vis,
        ident,
        ty,
        expr,
        ..
    } = declaration("global", arguments, item)?;
    Ok(on_bpf(
        "global",
        &quote! {
            #(#attrs)*
            #[unsafe(no_mangle)]
            #vis static #ident: #ty = rsl_ebpf::producer::declare_global::<#ty>(#expr);
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_select_the_section_and_keep_the_users_attributes() {
        let item = quote!(
            #[doc = "Calls."]
            pub static CALLS: Counters = Counters::new(1);
        );
        let source = map(Tokens::new(), item.clone()).unwrap().to_string();
        assert!(source.contains(r#"link_section = "maps""#));
        assert!(source.contains(r#"doc = "Calls.""#));
        assert!(source.contains("pub static CALLS : Counters"));

        // The loader finds a global by symbol in the read-only data section.
        let source = global(Tokens::new(), item).unwrap().to_string();
        assert!(!source.contains("link_section"));
        assert!(source.contains("declare_global"));
    }

    #[test]
    fn arguments_mutable_statics_and_other_items_are_rejected() {
        let good = quote!(
            static A: Counters = Counters::new(1);
        );
        for (arguments, item, reason) in [
            (quote!("name"), good, "takes no arguments"),
            (
                Tokens::new(),
                quote!(
                    static mut A: Counters = Counters::new(1);
                ),
                "immutable static",
            ),
            (
                Tokens::new(),
                quote!(
                    fn a() {}
                ),
                "expects a static",
            ),
        ] {
            for expand in [map, global] {
                let error = expand(arguments.clone(), item.clone()).unwrap_err();
                assert!(error.to_string().contains(reason), "{error}");
            }
        }
    }
}
