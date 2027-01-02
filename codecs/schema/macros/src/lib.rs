//! Derive logical descriptors without depending on a runtime codec.
#![forbid(unsafe_code)]

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::quote;
use std::collections::BTreeMap;
use syn::ext::IdentExt;
use syn::{DeriveInput, Error, LitInt, LitStr, Result};

/// Describe a named struct. Fields accept optional IDs and units.
#[proc_macro_derive(
    Schema,
    attributes(
        field,
        schema,
        __schema_path,
        variant,
        unknown,
        __contract_examples,
        __schema_xml,
        __schema_counted
    )
)]
pub fn derive(input: TokenStream) -> TokenStream {
    syn::parse(input)
        .and_then(expand)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// The codec emits a bare marker for adjacent tags and a string-input flag for external tags.
fn enum_mapping(input: &DeriveInput, rt: &Tokens, tags: &Tokens) -> Result<Tokens> {
    let Some(attr) = input
        .attrs
        .iter()
        .find(|a| a.path().is_ident("__schema_json"))
    else {
        return Ok(Tokens::new());
    };
    let mut parser = None;
    let mapping = if matches!(attr.meta, syn::Meta::List(_)) {
        let from_str = attr.parse_args::<syn::LitBool>()?;
        parser = from_str.value.then(|| json_parser(rt));
        quote!(#rt::Representation::JsonExternal { tags: &[#tags], from_str: #from_str })
    } else {
        quote!(#rt::Representation::Json(&[#tags]))
    };
    Ok(quote!(#parser const REPRESENTATIONS: &'static [#rt::Representation] = &[#mapping];))
}

/// Only conversion and string-input codecs supply replay operations.
fn json_parser(rt: &Tokens) -> Tokens {
    quote!(const JSON_PARSER: ::core::option::Option<&'static #rt::ParserExamples> =
        ::core::option::Option::Some(&<Self as #rt::JsonParser>::PARSER);)
}

fn expand(mut input: DeriveInput) -> Result<Tokens> {
    let mut path = None;
    let mut json = false;
    let (owner, minimum, closed) = macro_support::schema_options(&input)?;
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
        macro_support::runtime("schema")
            .or_else(|_| macro_support::runtime("contract").map(|p| quote!(#p::schema)))?
    };
    if let syn::Data::Enum(data) = &input.data {
        return enumeration(&input, data, &runtime, owner, json, closed);
    }
    if matches!(&input.data,syn::Data::Struct(data) if matches!(data.fields,syn::Fields::Unnamed(_)))
    {
        return domain(&input, &runtime, owner, minimum);
    }
    let mut ids = BTreeMap::new();
    let mut registrations = Tokens::new();
    let mut mappings = Tokens::new();
    let mut xml = Tokens::new();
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
        if let Some(attr) = field
            .attrs
            .iter()
            .find(|a| a.path().is_ident("__schema_xml"))
        {
            let location = attr.parse_args::<syn::Ident>()?;
            xml.extend(quote!((#label,#runtime::XmlLocation::#location),));
        }
        if json {
            mappings.extend(json_field(field, &runtime, &label)?);
        }
    }
    let reps = representations(&input, &runtime, json, &mappings, &xml)?;
    for lt in input.generics.lifetimes_mut() {
        lt.bounds.push(syn::parse_quote!('static));
    }
    let mut arguments = Tokens::new();
    for p in input.generics.type_params_mut() {
        p.bounds.push(syn::parse_quote!(#runtime::Schema));
        let ty = &p.ident;
        arguments.extend(quote!(fields.argument::<#ty>();));
    }
    let (params, types, clause) = input.generics.split_for_impl();
    let owner = owner.map(|s| quote!(const OWNER:&'static str=#s;));
    let name = input.ident;
    let label = name.unraw().to_string();
    Ok(quote! {
        impl #params #runtime::Schema for #name #types #clause {
            #owner
            fn declaration()->::core::any::TypeId{
                struct Declaration;
                ::core::any::TypeId::of::<Declaration>()
            }
            const NAME:&'static str=#label;
            #reps
            fn describe(fields:&mut #runtime::Fields<'_>){#arguments #registrations}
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

fn mapping(field: &syn::Field) -> Result<(LitStr, [bool; 9], Option<u128>)> {
    let attr = field
        .attrs
        .iter()
        .find(|a| a.path().is_ident("__schema_json"))
        .ok_or_else(|| Error::new_spanned(field, "missing resolved JSON mapping"))?;
    attr.parse_args_with(|s: syn::parse::ParseStream<'_>| {
        let key = s.parse::<LitStr>()?;
        let mut flags = [false; 9];
        for flag in &mut flags {
            s.parse::<syn::Token![,]>()?;
            *flag = s.parse::<syn::LitBool>()?.value;
        }
        let default = if s.is_empty() {
            None
        } else {
            s.parse::<syn::Token![,]>()?;
            Some(s.parse::<LitInt>()?.base10_parse::<u128>()?)
        };
        Ok((key, flags, default))
    })
}

fn json_field(field: &syn::Field, runtime: &Tokens, label: &str) -> Result<Tokens> {
    let ty = &field.ty;
    let (
        key,
        [
            required,
            omit_none,
            null_as_default,
            omit_if_default,
            three_state,
            explicit_none,
            bytes,
            base64,
            pad,
        ],
        default,
    ) = mapping(field)?;
    let binary = optional(bytes.then(|| {
        if base64 {
            quote!(#runtime::JsonBinary::Base64)
        } else {
            quote!(#runtime::JsonBinary::Hex)
        }
    }));
    let has_default = default.is_some();
    let default = optional(default);
    Ok(quote! {const {
    let depth = <#ty as #runtime::Schema>::OPTION_DEPTH;
    ::core::assert!(if #three_state {depth == 2} else if #explicit_none {depth == 1} else {depth <= 1},
        "JSON presence policy does not match option depth");
    ::core::assert!(!#null_as_default || depth == 0, "null_as_default would lose None");
    #runtime::JsonField{field:#label,binary:#binary,zero_pad:#pad,key:#key,default:#default,
    required:#required || (!#has_default && depth == 0),
    omit_none:#omit_none && depth != 0,
    null_as_default:#null_as_default,omit_if_default:#omit_if_default,three_state:#three_state}},})
}
/// Generate the checked constructor of an unsigned newtype with a declared minimum.
#[proc_macro_derive(TryFrom, attributes(schema))]
pub fn derive_try_from(input: TokenStream) -> TokenStream {
    syn::parse(input)
        .and_then(|input| constructor(&input))
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

fn constructor(input: &DeriveInput) -> Result<Tokens> {
    let inner = macro_support::unsigned_inner(input)?;
    let (_, minimum) = macro_support::newtype_options(input)?;
    let minimum =
        minimum.ok_or_else(|| Error::new_spanned(&input.ident, "expected #[schema(min = ...)]"))?;
    let name = &input.ident;
    let rt = macro_support::runtime("schema")
        .or_else(|_| macro_support::runtime("contract").map(|p| quote!(#p::schema)))?;
    Ok(quote! {
        impl ::core::convert::TryFrom<#inner> for #name {
            type Error=#rt::BelowMinimum;
            fn try_from(value:#inner)->::core::result::Result<Self,Self::Error>{
                let wide=<u128 as ::core::convert::From<#inner>>::from(value);
                if wide < #minimum {
                    ::core::result::Result::Err(#rt::BelowMinimum{value:wide,minimum:#minimum})
                }else{::core::result::Result::Ok(Self(value))}
            }
        }
    })
}

fn enumeration(
    input: &DeriveInput,
    data: &syn::DataEnum,
    rt: &Tokens,
    owner: Option<LitStr>,
    json: bool,
    closed: bool,
) -> Result<Tokens> {
    if !input.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &input.generics,
            "expected concrete enum",
        ));
    }
    let name = &input.ident;
    let label = name.unraw().to_string();
    let owner = owner.map_or_else(|| label.clone(), |s| s.value());
    let mut policy = if closed {
        quote!(Closed)
    } else {
        quote!(Undeclared)
    };
    let mut fallback = closed;
    let mut ids = std::collections::BTreeSet::new();
    let mut registrations = Tokens::new();
    let mut tags = Tokens::new();
    for variant in &data.variants {
        let meta = macro_support::variant(variant)?;
        if let Some(discard) = meta.unknown {
            if fallback {
                return Err(Error::new_spanned(variant, "conflicting unknown policies"));
            }
            fallback = true;
            policy = if discard {
                quote!(Discard)
            } else {
                quote!(Preserve)
            };
            continue;
        }
        if let Some(id) = meta.id {
            if !ids.insert(id) {
                return Err(Error::new_spanned(variant, "duplicate variant ID"));
            }
        }
        let id = optional(meta.id);
        let field = variant.ident.unraw().to_string();
        let tag = meta.tag;
        tags.extend(quote!(#rt::JsonField::required(#field,#tag),));
        let mut local = Tokens::new();
        let ty = match &variant.fields {
            syn::Fields::Unit => quote!(#rt::NoPayload),
            syn::Fields::Unnamed(f) => {
                let ty = &f.unnamed[0].ty;
                quote!(#ty)
            }
            syn::Fields::Named(f) => {
                let scope = format!(
                    "{owner}_variant_{}",
                    meta.id.map_or_else(|| field.clone(), |id| id.to_string())
                );
                let mut members = Tokens::new();
                let mut mapping = Tokens::new();
                let mut numbers = std::collections::BTreeSet::new();
                for member in &f.named {
                    let options = macro_support::field_options(&member.attrs)?;
                    if let Some((n, span)) = options.id {
                        if !numbers.insert(n) {
                            return Err(Error::new(span, "duplicate payload ID"));
                        }
                    }
                    let n = optional(options.id.map(|v| v.0));
                    let unit = optional(options.unit);
                    let key = member.ident.as_ref().unwrap().unraw().to_string();
                    let ty = &member.ty;
                    members.extend(quote!(fields.field::<#ty>(#key,#n,#unit);));
                    mapping.extend(quote!(const {
                        let mut m=#rt::JsonField::required(#key,#key);
                        let depth=<#ty as #rt::Schema>::OPTION_DEPTH;
                        ::core::assert!(depth<=1,"nested option in variant");
                        m.required=depth==0;
                        m.omit_none=depth==1;
                        m
                    },));
                }
                let reps=json.then(||quote!(const REPRESENTATIONS:&'static [#rt::Representation]=&[#rt::Representation::Json(&[#mapping])];));
                local = quote!(struct Payload; impl #rt::Schema for Payload{
                    const NAME:&'static str=#scope;
                    #reps
                    fn describe(fields:&mut #rt::Fields<'_>){#members}
                });
                quote!(Payload)
            }
        };
        registrations.extend(quote!({#local fields.field::<#ty>(#field,#id,None);}));
    }
    let reps = enum_mapping(input, rt, &tags)?;
    Ok(quote!(impl #rt::Schema for #name {
        const NAME:&'static str=#label;
        const OWNER:&'static str=#owner;
        const KIND:#rt::Kind=#rt::Kind::Enum(#rt::UnknownPolicy::#policy);
        #reps
        fn describe(fields:&mut #rt::Fields<'_>){#registrations}
    }))
}

fn representations(
    input: &DeriveInput,
    rt: &Tokens,
    json: bool,
    mappings: &Tokens,
    xml: &Tokens,
) -> Result<Tokens> {
    let mut entries = Tokens::new();
    if json {
        entries.extend(quote!(#rt::Representation::Json(&[#mappings]),));
    }
    if !xml.is_empty() {
        entries.extend(quote!(#rt::Representation::Xml(&[#xml]),));
    }
    for attr in input
        .attrs
        .iter()
        .filter(|a| a.path().is_ident("__schema_counted"))
    {
        let (count, width, field) = attr.parse_args_with(|s: syn::parse::ParseStream<'_>| {
            let count = s.parse::<LitStr>()?;
            s.parse::<syn::Token![,]>()?;
            let width = s.parse::<syn::Ident>()?;
            s.parse::<syn::Token![,]>()?;
            Ok((count, width, s.parse::<LitStr>()?))
        })?;
        entries.extend(
            quote!(#rt::Representation::Counted{count:#count,bits:#width::BITS,field:#field},),
        );
    }
    Ok(quote!(const REPRESENTATIONS:&'static [#rt::Representation]=&[#entries];))
}

/// Inspect a bnb temporary count followed by a counted field. Place above bin.
#[proc_macro_attribute]
pub fn counted(args: TokenStream, input: TokenStream) -> TokenStream {
    if !args.is_empty() {
        return Error::new(proc_macro2::Span::call_site(), "expected #[counted]")
            .into_compile_error()
            .into();
    }
    syn::parse(input)
        .and_then(counted_layout)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

fn counted_layout(mut input: DeriveInput) -> Result<Tokens> {
    if !input
        .attrs
        .iter()
        .any(|a| a.path().segments.last().is_some_and(|s| s.ident == "bin"))
    {
        return Err(Error::new_spanned(
            &input.ident,
            "place counted above #[bnb::bin(...)]",
        ));
    }
    let mut temps = BTreeMap::new();
    let mut layouts = Vec::new();
    for field in &macro_support::fields(&mut input)?.named {
        let name = field
            .ident
            .as_ref()
            .expect("named field")
            .unraw()
            .to_string();
        for attr in field.attrs.iter().filter(|a| a.path().is_ident("br")) {
            attr.parse_nested_meta(|m| {
                if m.path.is_ident("temp") {
                    let syn::Type::Path(path) = &field.ty else {
                        return Err(m.error("expected unsigned count"));
                    };
                    let Some(width) = path.path.get_ident() else {
                        return Err(m.error("expected unsigned count"));
                    };
                    if !matches!(width.to_string().as_str(), "u8" | "u16" | "u32" | "u64") {
                        return Err(m.error("expected unsigned count"));
                    }
                    temps.insert(name.clone(), width.clone());
                } else if m.path.is_ident("count") {
                    let count = m.value()?.parse::<syn::Ident>()?.unraw().to_string();
                    let width = temps
                        .remove(&count)
                        .ok_or_else(|| m.error("expected a preceding temporary count"))?;
                    layouts.push(syn::parse_quote!(#[__schema_counted(#count,#width,#name)]));
                } else {
                    return Err(m.error("counted inspection supports temp and count only"));
                }
                Ok(())
            })?;
        }
    }
    if layouts.is_empty() || !temps.is_empty() {
        return Err(Error::new_spanned(
            &input.ident,
            "expected paired temp and count fields",
        ));
    }
    input.attrs.append(&mut layouts);
    Ok(quote!(#input))
}

fn domain(
    input: &DeriveInput,
    runtime: &Tokens,
    owner: Option<LitStr>,
    minimum: Option<u128>,
) -> Result<Tokens> {
    let inner = macro_support::unsigned_inner(input)?;
    let name = &input.ident;
    let label = name.unraw().to_string();
    let owner = owner.map_or_else(|| label.clone(), |v| v.value());
    let minimum = optional(minimum);
    let mapping = input
        .attrs
        .iter()
        .find(|a| a.path().is_ident("__schema_json"))
        .map(|attr| {
            let kind = if attr.parse_args::<syn::LitBool>()?.value {
                quote!(#runtime::Representation::JsonUnsignedFromStr)
            } else {
                quote!(#runtime::Representation::JsonUnsigned)
            };
            Ok::<_, Error>(
                quote!(const REPRESENTATIONS: &'static [#runtime::Representation] = &[#kind];),
            )
        })
        .transpose()?;
    let parser = mapping.as_ref().map(|_| json_parser(runtime));
    Ok(quote! {
        impl #runtime::Schema for #name {
            const NAME:&'static str=#label;
            const OWNER:&'static str=#owner;
            const KIND:#runtime::Kind=#runtime::Kind::Newtype{bits:#inner::BITS,minimum:#minimum};
            #mapping
            #parser
            fn describe(_: &mut #runtime::Fields<'_>){}
        }
    })
}
