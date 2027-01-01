//! Derive logical descriptors without depending on a runtime codec.
#![forbid(unsafe_code)]

use proc_macro::TokenStream;
use proc_macro_crate::{FoundCrate, crate_name};
use proc_macro2::{Span, TokenStream as Tokens};
use quote::{format_ident, quote};
use std::collections::BTreeMap;
use syn::ext::IdentExt;
use syn::{Data, DeriveInput, Error, Fields, LitInt, LitStr, Result};

/// Describe a non-generic named struct. Fields accept an optional
/// `#[field(id = 1, unit = "Hz")]` declaration.
#[proc_macro_derive(Schema, attributes(field))]
pub fn derive(input: TokenStream) -> TokenStream {
    syn::parse(input)
        .and_then(expand)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

fn expand(input: DeriveInput) -> Result<Tokens> {
    if let Some(attr) = input.attrs.iter().find(|a| a.path().is_ident("field")) {
        return Err(Error::new_spanned(attr, "place #[field(...)] on a field"));
    }
    if !input.generics.params.is_empty() {
        return Err(Error::new_spanned(
            input.generics,
            "generic schemas are not supported yet",
        ));
    }
    let name = input.ident;
    let Data::Struct(data) = input.data else {
        return Err(Error::new_spanned(name, "Schema requires a named struct"));
    };
    let Fields::Named(fields) = data.fields else {
        return Err(Error::new_spanned(name, "Schema requires named fields"));
    };
    let runtime = match crate_name("schema").map_err(|e| Error::new(Span::call_site(), e))? {
        FoundCrate::Itself => quote!(::schema),
        FoundCrate::Name(n) => {
            let ident = format_ident!("{n}");
            quote!(::#ident)
        }
    };
    let mut ids = BTreeMap::new();
    let mut registrations = Tokens::new();
    for field in fields.named {
        let mut id = None;
        let mut unit = None;
        for attr in field.attrs.iter().filter(|a| a.path().is_ident("field")) {
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("id") {
                    if id.is_some() {
                        return Err(meta.error("duplicate id annotation"));
                    }
                    let lit: LitInt = meta.value()?.parse()?;
                    if !matches!(lit.suffix(), "" | "u32") {
                        return Err(Error::new(lit.span(), "expected a u32 field ID"));
                    }
                    let number = lit.base10_parse::<u32>()?;
                    if let Some(first) = ids.insert(number, lit.span()) {
                        let mut err =
                            Error::new(lit.span(), format!("duplicate field ID {number}"));
                        err.combine(Error::new(first, "first declared here"));
                        return Err(err);
                    }
                    id = Some(number);
                } else if meta.path.is_ident("unit") {
                    if unit.is_some() {
                        return Err(meta.error("duplicate unit annotation"));
                    }
                    let lit: LitStr = meta.value()?.parse()?;
                    if lit.value().trim().is_empty() {
                        return Err(Error::new(lit.span(), "unit cannot be empty"));
                    }
                    unit = Some(lit);
                } else {
                    return Err(meta.error("expected id or unit"));
                }
                Ok(())
            })?;
        }
        let ident = field.ident.expect("named field");
        let label = ident.unraw().to_string();
        let ty = field.ty;
        let id = optional(id);
        let unit = optional(unit);
        registrations.extend(quote! { fields.field::<#ty>(#label, #id, #unit); });
    }
    let label = name.unraw().to_string();
    Ok(quote! {
        impl #runtime::Schema for #name {
            const NAME: &'static str = #label;
            fn describe(fields: &mut #runtime::Fields<'_>) { #registrations }
        }
    })
}

fn optional<T: quote::ToTokens>(value: Option<T>) -> Tokens {
    if let Some(v) = value {
        quote!(::core::option::Option::Some(#v))
    } else {
        quote!(::core::option::Option::None)
    }
}
