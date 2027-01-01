//! Resolve JSON field policy once for the reader, writer and optional schema.
#![forbid(unsafe_code)]

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use std::collections::BTreeSet;
use syn::{DeriveInput, Error, LitInt, LitStr, Result, ext::IdentExt};

/// Generate JSON read and write implementations for a named struct.
#[proc_macro_attribute]
pub fn codec(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(args, input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// Resolved policy for one always-emitted JSON member.
struct Policy {
    /// Decoded JSON name.
    key: LitStr,

    /// Absent means the field is required.
    default: Option<LitInt>,
}

fn policy(field: &mut syn::Field) -> Result<Policy> {
    let ident = field.ident.as_ref().expect("named field");
    let mut name = None;
    let mut default = None;
    let mut required = false;
    for attr in field.attrs.iter().filter(|a| a.path().is_ident("json")) {
        attr.parse_nested_meta(|m|{
            if m.path.is_ident("name")&&name.is_none(){
                name=Some(m.value()?.parse::<LitStr>()?);
            }else if m.path.is_ident("default")&&default.is_none()&&!required{
                let value=m.value()?.parse::<LitInt>()?;
                if !value.suffix().is_empty(){return Err(m.error("use an unsuffixed unsigned default"));}
                value.base10_parse::<u128>()?;
                default=Some(value);
            }else if m.path.is_ident("required")&&!required&&default.is_none(){
                required=true;
            }else{return Err(m.error("unsupported or conflicting JSON option, expected name and either required or default"));}
            Ok(())
        })?;
    }
    field.attrs.retain(|a| !a.path().is_ident("json"));
    Ok(Policy {
        key: name.unwrap_or_else(|| LitStr::new(&ident.unraw().to_string(), ident.span())),
        default,
    })
}

fn declaration(args: TokenStream, input: TokenStream) -> Result<DeriveInput> {
    let format: syn::Ident = syn::parse(args)?;
    if format != "json" {
        return Err(Error::new_spanned(
            format,
            "only #[codec(json)] is supported",
        ));
    }
    let item: DeriveInput = syn::parse(input)?;
    if let Some(attr) = item.attrs.iter().find(|a| {
        a.path()
            .segments
            .last()
            .is_some_and(|s| s.ident == "contract")
    }) {
        return Err(Error::new_spanned(
            attr,
            "place #[contract(...)] above #[codec(json)]",
        ));
    }
    if let Some(attr) = item.attrs.iter().find(|a| a.path().is_ident("json")) {
        return Err(Error::new_spanned(attr, "place #[json(...)] on a field"));
    }
    Ok(item)
}
fn expand(args: TokenStream, input: TokenStream) -> Result<Tokens> {
    let mut item = declaration(args, input)?;
    let rt = macro_support::runtime("codec")?;
    // Register metadata even when Schema is imported under an alias or absent.
    item.attrs
        .push(syn::parse_quote!(#[derive(#rt::__JsonMapping)]));
    item.attrs.push(syn::parse_quote!(#[__schema_json]));
    let mut checks = Tokens::new();
    let json = quote!(#rt::json);
    let mut keys = BTreeSet::new();
    let mut declarations = Tokens::new();
    let mut reads = Tokens::new();
    let mut writes = Tokens::new();
    let mut init = Tokens::new();
    for (index, field) in macro_support::fields(&mut item)?
        .named
        .iter_mut()
        .enumerate()
    {
        if let Some(attr) = field
            .attrs
            .iter()
            .find(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
        {
            return Err(Error::new_spanned(
                attr,
                "conditional JSON fields are not supported",
            ));
        }
        let Policy { key, default } = policy(field)?;
        if !keys.insert(key.value()) {
            return Err(Error::new_spanned(key, "duplicate JSON key"));
        }
        {
            let fallback = default.as_ref().map(|n| quote!(,#n));
            field
                .attrs
                .push(syn::parse_quote!(#[__schema_json(#key #fallback)]));
        }
        let ident = field.ident.as_ref().expect("named field");
        let ty = &field.ty;
        let slot = format_ident!("__slot_{index}");
        declarations.extend(quote! {let mut #slot=::core::option::Option::None;});
        reads.extend(quote!{#key=>{#slot=::core::option::Option::Some(<#ty as #json::Decode<'de>>::decode(value)?);},});
        writes.extend(quote! {object.field(#key,&self.#ident)?;});
        let resolved = if let Some(n) = default {
            let wide = n.base10_parse::<u128>()?;
            checks.extend(quote! {
                const _: () = ::core::assert!(#wide <= <#ty>::MAX as u128,
                    "JSON default exceeds field range");
            });
            quote!(#slot.unwrap_or(#n))
        } else {
            quote!(#slot.ok_or_else(||object.missing(#key))?)
        };
        init.extend(quote!(#ident:#resolved,));
    }
    let mut write = item.generics.clone();
    for p in write.type_params_mut() {
        p.bounds.push(syn::parse_quote!(#json::Encode));
    }
    let mut read = item.generics.clone();
    for p in read.type_params_mut() {
        p.bounds.push(syn::parse_quote!(#json::Decode<'de>));
    }
    read.params.insert(0, syn::parse_quote!('de));
    let (encode, types, clause) = write.split_for_impl();
    let (decode, _, _) = read.split_for_impl();
    let ty = &item.ident;
    Ok(quote! {
        #item
        #checks
        impl #encode #json::Encode for #ty #types #clause {
            fn encode(&self,out:#json::Encoder<'_>)->::core::result::Result<(),#json::EncodeError>{
                out.object(|object|{#writes ::core::result::Result::Ok(())})
            }
        }
        impl #decode #json::Decode<'de> for #ty #types #clause {
            fn decode(input:#json::Decoder<'de,'_>)->::core::result::Result<Self,#json::DecodeError>{
                input.object(|object|{
                    #declarations
                    object.each(|key,value|{
                        match key {#reads _=>value.skip()?,}
                        ::core::result::Result::Ok(())
                    })?;
                    ::core::result::Result::Ok(Self{#init})
                })
            }
        }
    })
}

/// Register private metadata without forcing a schema dependency on plain codecs.
#[doc(hidden)]
#[proc_macro_derive(__JsonMapping, attributes(__schema_json))]
pub fn mapping(_: TokenStream) -> TokenStream {
    TokenStream::new()
}
