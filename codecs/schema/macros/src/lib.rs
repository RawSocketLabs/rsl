//! Derive logical descriptors without depending on a runtime codec.
#![forbid(unsafe_code)]

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::quote;
use std::collections::BTreeMap;
use syn::ext::IdentExt;
use syn::{DeriveInput, Error, LitInt, LitStr, Result};

/// Describe a named struct. Fields accept optional IDs and units.
#[proc_macro_derive(Schema, attributes(field, __schema_path))]
pub fn derive(input: TokenStream) -> TokenStream {
    syn::parse(input)
        .and_then(expand)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

fn expand(mut input: DeriveInput) -> Result<Tokens> {
    let mut path = None;
    let mut json = false;
    for attr in &input.attrs {
        if attr.path().is_ident("field") {
            return Err(Error::new_spanned(attr, "place #[field(...)] on a field"));
        }
        if attr.path().is_ident("__schema_path") {
            path = Some(attr.parse_args::<syn::Path>()?);
        }
        if attr.path().is_ident("__schema_json") {
            json = true;
        }
        if attr
            .path()
            .segments
            .last()
            .is_some_and(|s| s.ident == "codec" || s.ident == "contract")
        {
            return Err(Error::new_spanned(
                attr,
                "place #[derive(Schema)] below #[codec(json)] or omit it with #[contract]",
            ));
        }
    }
    let runtime = if let Some(path) = path {
        quote!(#path)
    } else {
        macro_support::runtime("schema")?
    };
    let mut ids = BTreeMap::new();
    let mut registrations = Tokens::new();
    let mut mappings = Tokens::new();
    for field in &macro_support::fields(&mut input)?.named {
        let macro_support::FieldOptions { id, unit } = macro_support::field_options(&field.attrs)?;
        if let Some((number, span)) = id {
            if let Some(first) = ids.insert(number, span) {
                let mut err = Error::new(span, format!("duplicate field ID {number}"));
                err.combine(Error::new(first, "first declared here"));
                return Err(err);
            }
        }
        let ident = field.ident.as_ref().expect("named field");
        let label = ident.unraw().to_string();
        let ty = &field.ty;
        let id = optional(id.map(|pair| pair.0));
        let unit = optional(unit);
        registrations.extend(quote! {fields.field::<#ty>(#label,#id,#unit);});
        if json {
            let attr = field
                .attrs
                .iter()
                .find(|a| a.path().is_ident("__schema_json"))
                .ok_or_else(|| Error::new_spanned(field, "missing resolved JSON mapping"))?;
            let (key, default) = attr.parse_args_with(|s: syn::parse::ParseStream<'_>| {
                let key = s.parse::<LitStr>()?;
                let default = if s.is_empty() {
                    None
                } else {
                    s.parse::<syn::Token![,]>()?;
                    Some(s.parse::<LitInt>()?.base10_parse::<u128>()?)
                };
                Ok((key, default))
            })?;
            let default = optional(default);
            mappings.extend(quote! {#runtime::JsonField{field:#label,key:#key,default:#default},});
        }
    }
    let reps=json.then(||quote!{const REPRESENTATIONS:&'static [#runtime::Representation]=&[#runtime::Representation::Json(&[#mappings])];});
    let name = input.ident;
    let label = name.unraw().to_string();
    Ok(quote! {
        impl #runtime::Schema for #name{
            const NAME:&'static str=#label;
            #reps
            fn describe(fields:&mut #runtime::Fields<'_>){#registrations}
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
