//! Resolve JSON field policy once for the reader, writer and optional schema.
#![forbid(unsafe_code)]

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use std::collections::BTreeSet;
use syn::{DeriveInput, Error, LitInt, LitStr, Result, ext::IdentExt};

mod cases;

/// Infer scalar inputs in a constant `Cases::new()` chain.
///
/// `#[codec::cases(Self::new)]` wraps each expected value in `Self::new`.
/// Unsuffixed integer inputs become decimal number tokens and string literals
/// become decoded string contents. Use explicit `Input` expressions for other
/// inputs or to preserve exact spelling. Canonical output stays byte-exact.
#[proc_macro_attribute]
pub fn cases(args: TokenStream, input: TokenStream) -> TokenStream {
    cases::expand(
        &syn::parse_macro_input!(args as syn::ExprPath),
        syn::parse_macro_input!(input),
    )
    .unwrap_or_else(Error::into_compile_error)
    .into()
}

/// Generate JSON readers and writers for records and enums.
/// `#[codec(json, external)]` maps each single-payload variant to an object key.
/// Exactly one declared key is required. Other members are validated and skipped.
/// Attach a typed list with `cases = CASES` on unsigned conversions or external
/// enums with string inputs. JSON publications inherit these checks through Schema.
/// Add `from_str` to also accept strings via `FromStr` without changing output.
#[proc_macro_attribute]
pub fn codec(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(args, input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// Overrides for one JSON object member.
#[allow(clippy::struct_excessive_bools)] // Independent attribute switches.
#[derive(Default)]
struct Policy {
    /// Represent a byte collection as a string.
    bytes: bool,

    /// Use standard Base64 for a byte string.
    base64: bool,

    /// Accept short arrays with zero fill.
    pad: bool,

    /// Explicit wire name.
    name: Option<LitStr>,

    /// Unsigned fallback for absent keys.
    default: Option<LitInt>,

    /// Explicit presence requirement.
    required: bool,

    /// True for null, false for omission.
    none: Option<bool>,

    /// Map null to the scalar fallback.
    null_as_default: bool,

    /// Suppress values equal to the fallback.
    omit_if_default: bool,

    /// Distinguish absent, null and present.
    three_state: bool,
}

fn policy(field: &mut syn::Field) -> Result<Policy> {
    let mut p = Policy::default();
    for attr in field.attrs.iter().filter(|a| a.path().is_ident("codec")) {
        attr.parse_nested_meta(|m| {
            if m.path.is_ident("bytes") && !p.bytes {
                p.bytes = true;
            } else if m.path.is_ident("pad") && !p.pad {
                let n = m.value()?.parse::<LitInt>()?;
                if !n.suffix().is_empty() || n.base10_parse::<u8>()? != 0 {
                    return Err(m.error("expected pad = 0"));
                }
                p.pad = true;
            } else {
                return Err(m.error("expected bytes or pad = 0"));
            }
            Ok(())
        })?;
    }
    for attr in field.attrs.iter().filter(|a| a.path().is_ident("json")) {
        attr.parse_nested_meta(|m| {
            if m.path.is_ident("base64") && !p.base64 {
                p.base64 = true;
            } else if m.path.is_ident("name") && p.name.is_none() {
                p.name = Some(m.value()?.parse()?);
            } else if m.path.is_ident("default") && p.default.is_none() && !p.required {
                let value = m.value()?.parse::<LitInt>()?;
                if !value.suffix().is_empty() {
                    return Err(m.error("use an unsuffixed unsigned default"));
                }
                value.base10_parse::<u128>()?;
                p.default = Some(value);
            } else if m.path.is_ident("required") && !p.required && p.default.is_none() {
                p.required = true;
            } else if m.path.is_ident("none") && p.none.is_none() {
                let mode = m.value()?.parse::<syn::Ident>()?;
                p.none = Some(match mode.to_string().as_str() {
                    "null" => true,
                    "omit" => false,
                    _ => return Err(m.error("expected none = null or none = omit")),
                });
            } else if m.path.is_ident("three_state") && !p.three_state {
                p.three_state = true;
            } else if m.path.is_ident("null_as_default") && !p.null_as_default {
                p.null_as_default = true;
            } else if m.path.is_ident("omit_if_default") && !p.omit_if_default {
                p.omit_if_default = true;
            } else {
                return Err(m.error("unsupported or conflicting JSON option"));
            }
            Ok(())
        })?;
    }
    if (p.null_as_default || p.omit_if_default) && p.default.is_none() {
        return Err(Error::new_spanned(
            field,
            "null_as_default and omit_if_default require a default",
        ));
    }
    if (p.required || p.default.is_some()) && (p.none == Some(false) || p.three_state)
        || p.three_state && p.none == Some(true)
    {
        return Err(Error::new_spanned(
            field,
            "JSON presence policy would lose a state",
        ));
    }
    if p.base64 && !p.bytes {
        return Err(Error::new_spanned(field, "base64 requires #[codec(bytes)]"));
    }
    if (p.bytes || p.pad) && (p.default.is_some() || p.three_state || p.none.is_some()) {
        return Err(Error::new_spanned(
            field,
            "collection overrides require a non-optional collection",
        ));
    }
    field
        .attrs
        .retain(|a| !a.path().is_ident("json") && !a.path().is_ident("codec"));
    Ok(p)
}

fn declaration(input: TokenStream) -> Result<DeriveInput> {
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
    let mut item = declaration(input)?;
    let legacy = item
        .attrs
        .iter()
        .find(|a| a.path().is_ident("__contract_examples"))
        .map(syn::Attribute::parse_args::<syn::Path>)
        .transpose()?;
    let mut examples = None;
    let mut via = None;
    let mut json_format = false;
    let mut external = false;
    let mut from_str = false;
    syn::parse::Parser::parse(
        syn::meta::parser(|m| {
            if m.path.is_ident("json") && !json_format {
                json_format = true;
            } else if m.path.is_ident("external") && !external {
                external = true;
            } else if m.path.is_ident("from_str") && !from_str {
                from_str = true;
            } else if m.path.is_ident("cases") || m.path.is_ident("examples") {
                if legacy.is_some() || examples.is_some() {
                    return Err(m.error("duplicate cases"));
                }
                examples = Some(m.value()?.parse::<syn::Path>()?);
            } else if m.path.is_ident("via") && via.is_none() {
                via = Some(m.value()?.parse::<syn::Ident>()?);
            } else {
                return Err(m.error("expected json, external, from_str or via = unsigned"));
            }
            Ok(())
        }),
        args,
    )?;
    if (external || (from_str && via.is_none()))
        && !(json_format && external && via.is_none() && matches!(item.data, syn::Data::Enum(_)))
    {
        return Err(Error::new_spanned(
            &item.ident,
            "expected #[codec(json, external)] on an enum or #[codec(via = unsigned)] on a scalar, optionally with from_str",
        ));
    }
    if !json_format && via.is_none() {
        return Err(Error::new_spanned(&item.ident, "expected a codec"));
    }
    let rt = macro_support::runtime("codec")?;
    if let Some(path) = &examples {
        if via.is_none() && !from_str {
            return Err(Error::new_spanned(
                path,
                "cases require via = unsigned or json, external, from_str",
            ));
        }
    }
    let cases = examples.or(legacy);
    if external {
        let parser =
            from_str.then(|| parser_examples(&rt, &item.ident, None, true, cases.as_ref()));
        // A derive sees variant attributes after Rust has expanded cfg_attr.
        item.attrs
            .push(syn::parse_quote!(#[derive(#rt::__ExternalJson)]));
        item.attrs
            .push(syn::parse_quote!(#[__schema_json(#from_str)]));
        return Ok(quote!(#item #parser));
    }
    // Register metadata even when Schema is imported under an alias or absent.
    item.attrs
        .push(syn::parse_quote!(#[derive(#rt::__JsonMapping)]));
    if let Some(via) = via {
        return scalar(item, &rt, via, from_str, cases.as_ref());
    }
    item.attrs.push(syn::parse_quote!(#[__schema_json]));
    let json = quote!(#rt::json);
    if let syn::Data::Enum(data) = &item.data {
        return enumeration(&item, data, &rt, &json);
    }
    record(item, &json)
}

/// Keep the numeric writer and select a reader by the JSON token.
fn scalar(
    mut item: DeriveInput,
    rt: &Tokens,
    via: syn::Ident,
    from_str: bool,
    cases: Option<&syn::Path>,
) -> Result<Tokens> {
    if macro_support::unsigned_inner(&item)? != &via {
        return Err(Error::new_spanned(
            via,
            "via must match the unsigned newtype field",
        ));
    }
    item.attrs
        .push(syn::parse_quote!(#[__schema_json(#from_str)]));
    let text = string_reader(from_str);
    let name = &item.ident;
    let parser = parser_examples(rt, name, Some(&via), from_str, cases);
    Ok(quote! {
        #item
        #parser
        impl #rt::json::Encode for #name {
            fn encode(&self,out:#rt::json::Encoder<'_>)->::core::result::Result<(),#rt::json::EncodeError>{
                let value=<#via as ::core::convert::From<Self>>::from(*self);
                #rt::json::Encode::encode(&value,out)
            }
        }
        impl<'__codec_de> #rt::json::Decode<'__codec_de> for #name {
            fn decode(input:#rt::json::Decoder<'__codec_de,'_>)->::core::result::Result<Self,#rt::json::DecodeError>{
                #text
                input.convert::<#via,Self>()
            }
        }
    })
}

/// Generate object fields and format-specific bounds for a named record.
fn record(mut item: DeriveInput, json: &Tokens) -> Result<Tokens> {
    let concrete = item.generics.params.is_empty();
    let Generated {
        checks,
        declarations,
        reads,
        writes,
        init,
    } = fields(&mut item, json, concrete)?;
    let ty = &item.ident;
    let check = concrete.then(|| quote!(const _: () = <#ty as #json::Encode>::CHECK_FIELDS;));
    let mut write = item.generics.clone();
    for p in write.type_params_mut() {
        p.bounds.push(syn::parse_quote!(#json::Encode));
    }
    let mut read = item.generics.clone();
    for p in read.type_params_mut() {
        p.bounds.push(syn::parse_quote!(#json::Decode<'__codec_de>));
    }
    let mut de: syn::LifetimeParam = syn::parse_quote!('__codec_de);
    for lt in read.lifetimes() {
        de.bounds.push(lt.lifetime.clone());
    }
    read.params.insert(0, syn::GenericParam::Lifetime(de));
    let (encode, types, clause) = write.split_for_impl();
    let (decode, _, _) = read.split_for_impl();
    Ok(quote! {
        #item
        #check
        impl #encode #json::Encode for #ty #types #clause {
            const CHECK_FIELDS: () = {#checks};
            fn encode(&self,out:#json::Encoder<'_>)->::core::result::Result<(),#json::EncodeError>{
                out.object(|object|{#writes ::core::result::Result::Ok(())})
            }
        }
        impl #decode #json::Decode<'__codec_de> for #ty #types #clause {
            fn decode(input:#json::Decoder<'__codec_de,'_>)->::core::result::Result<Self,#json::DecodeError>{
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

fn string_reader(from_str: bool) -> Option<Tokens> {
    from_str.then(|| {
        quote!(if input.starts_string() {
            return input.parse();
        })
    })
}

/// Keep historical verification available independently of current case registration.
fn parser_examples(
    wire: &Tokens,
    ty: &syn::Ident,
    via: Option<&syn::Ident>,
    from_str: bool,
    cases: Option<&syn::Path>,
) -> Tokens {
    let reader = match (via, from_str) {
        (Some(_), true) => quote!(#wire::CaseReader::Both),
        (Some(_), false) => quote!(#wire::CaseReader::Number),
        (None, _) => quote!(#wire::CaseReader::String),
    };
    let number = via.map(|inner| quote! {
        #wire::Input::Number(text) => {
            #wire::json::decode::<#inner>(text.as_bytes()).map_err(|_| "expected one unsigned JSON integer in range")?;
            text.as_bytes()
        }
    });
    let prepare = quote! {
        let encoded;
        let bytes = match input {
            #number
            #wire::Input::String(text) if #from_str => {
                encoded = #wire::json::encode(text).map_err(|_| "could not encode example")?;
                encoded.as_slice()
            }
            _ => return ::core::result::Result::Err("unsupported case input"),
        };
    };
    let (encode, compare) = if let Some(inner) = via {
        (
            quote!(|value| #wire::json::encode(&value.0)),
            quote! {
                let value=#wire::json::decode::<#inner>(object.as_bytes()).map_err(|_| "expected integer unreadable")?;
                actual.0 == value
            },
        )
    } else {
        let equality = if cases.is_some() {
            quote!(actual == value)
        } else {
            // Existing plain FromStr codecs need not implement PartialEq.
            quote! {
                use #wire::MissingEquality as _;
                #wire::Compare(&actual).matches(&value)?
            }
        };
        (
            quote!(#wire::json::encode),
            quote! {
                let value=#wire::json::decode::<#ty>(object.as_bytes()).map_err(|_| "expected object unreadable")?;
                #equality
            },
        )
    };
    let freeze = if let Some(path) = cases {
        quote!(|| #wire::ParserExamples::encode_cases::<#ty, _, _>(
            ::core::convert::AsRef::as_ref(&#path), #reader, #encode,
        ))
    } else {
        quote!(|| ::core::result::Result::Ok(::core::default::Default::default()))
    };
    quote! {
        impl #wire::JsonParser for #ty {
            const PARSER: #wire::ParserExamples = #wire::ParserExamples {
                freeze: #freeze,
                canonical: |input, output| {
                    #prepare
                    let value = #wire::json::decode::<#ty>(bytes).map_err(|_| "expected acceptance")?;
                    let actual = #wire::json::encode(&value).map_err(|_| "could not encode parsed value")?;
                    if actual != output.as_bytes() {
                        return ::core::result::Result::Err("canonical output bytes changed");
                    }
                    ::core::result::Result::Ok(())
                },
                verify: |input, expected| {
                    use ::core::{option::Option::{None, Some}, result::Result::{Err, Ok}};
                    #prepare
                    match (#wire::json::decode::<#ty>(bytes), expected) {
                        (Ok(actual), Some(object)) => {
                            let matches = { #compare };
                            if !matches { return Err("meaning changed"); }
                            Ok(())
                        }
                        (Ok(_), None) => Err("expected rejection"),
                        (Err(e), None) if ::core::matches!(e.kind, #wire::json::ErrorKind::Conversion(_)) => Ok(()),
                        (Err(_), None) => Err("input failed before conversion"),
                        (Err(_), Some(_)) => Err("expected acceptance"),
                    }
                },
            };
        }
    }
}

/// Register private metadata without forcing a schema dependency on plain codecs.
#[doc(hidden)]
#[proc_macro_derive(__JsonMapping, attributes(__schema_json, variant, unknown, field))]
pub fn mapping(_: TokenStream) -> TokenStream {
    TokenStream::new()
}

/// Expand external tags after conditional variant attributes have resolved.
#[doc(hidden)]
#[proc_macro_derive(__ExternalJson, attributes(__schema_json, variant, unknown, field))]
pub fn external(input: TokenStream) -> TokenStream {
    let item = syn::parse_macro_input!(input as DeriveInput);
    external_enum(&item)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// Generate a single-pass key dispatch for externally tagged newtype variants.
fn external_enum(item: &DeriveInput) -> Result<Tokens> {
    let syn::Data::Enum(data) = &item.data else {
        return Err(Error::new_spanned(item, "expected an enum"));
    };
    let from_str = item
        .attrs
        .iter()
        .find(|a| a.path().is_ident("__schema_json"))
        .ok_or_else(|| Error::new_spanned(item, "use #[codec(json, external)]"))?
        .parse_args::<syn::LitBool>()?
        .value;
    if !item.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &item.generics,
            "use a concrete enum payload type",
        ));
    }
    let rt = macro_support::runtime("codec")?;
    let json = quote!(#rt::json);
    let name = &item.ident;
    let mut tags = BTreeSet::new();
    let mut writes = Tokens::new();
    let mut reads = Tokens::new();
    for variant in &data.variants {
        let meta = macro_support::variant(variant)?;
        if meta.unknown.is_some() || !matches!(variant.fields, syn::Fields::Unnamed(_)) {
            return Err(Error::new_spanned(
                variant,
                "external variants require one unnamed payload and no unknown fallback",
            ));
        }
        let id = &variant.ident;
        let tag = meta.tag;
        if !tags.insert(tag.clone()) {
            return Err(Error::new_spanned(variant, "duplicate JSON tag"));
        }
        writes.extend(quote!(Self::#id(value)=>out.object(|o|o.field(#tag,value)),));
        reads.extend(quote!(#tag=>::core::option::Option::Some(|value| #json::Decode::decode(value).map(Self::#id)),));
    }
    let text = string_reader(from_str);
    Ok(quote! {
        impl #json::Encode for #name {
            fn encode(&self,out:#json::Encoder<'_>)->::core::result::Result<(),#json::EncodeError>{
                match self {#writes}
            }
        }
        impl<'__codec_de> #json::Decode<'__codec_de> for #name {
            fn decode(input:#json::Decoder<'__codec_de,'_>)->::core::result::Result<Self,#json::DecodeError>{
                #text
                input.external(|tag| match tag { #reads _ => ::core::option::Option::None })
            }
        }
    })
}

/// Code fragments assembled in field order.
struct Generated {
    /// Static assertions for concrete structs.
    checks: Tokens,

    /// Temporary slots for decoded members.
    declarations: Tokens,

    /// Dispatch arms.
    reads: Tokens,

    /// Object field emission.
    writes: Tokens,

    /// Final struct construction.
    init: Tokens,
}

fn fields(item: &mut DeriveInput, json: &Tokens, concrete: bool) -> Result<Generated> {
    let mut checks = Tokens::new();
    let mut keys = BTreeSet::new();
    let mut declarations = Tokens::new();
    let mut reads = Tokens::new();
    let mut writes = Tokens::new();
    let mut init = Tokens::new();
    for (index, field) in macro_support::fields(item)?.named.iter_mut().enumerate() {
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
        let Policy {
            bytes,
            base64,
            pad,
            name,
            default,
            required,
            none,
            three_state,
            null_as_default,
            omit_if_default,
        } = policy(field)?;
        let ident = field.ident.as_ref().expect("named field");
        let key = name.unwrap_or_else(|| LitStr::new(&ident.unraw().to_string(), ident.span()));
        if !keys.insert(key.value()) {
            return Err(Error::new_spanned(key, "duplicate JSON key"));
        }
        let omit_none = !none.unwrap_or(required || default.is_some());
        let explicit_none = none.is_some();
        let fallback = default.as_ref().map(|n| quote!(,#n));
        field.attrs.push(syn::parse_quote!(#[__schema_json(#key,#required,#omit_none,#null_as_default,#omit_if_default,#three_state,#explicit_none,#bytes,#base64,#pad #fallback)]));
        let ty = &field.ty;
        let slot = format_ident!("__slot_{index}");
        let decode = quote!(<#ty as #json::Decode<'__codec_de>>);
        let encode = quote!(<#ty as #json::Encode>);
        let mut validate = if three_state {
            quote!(::core::assert!(depth == 2, "three_state requires Option<Option<T>>");)
        } else if none.is_some() {
            quote!(::core::assert!(depth == 1, "none requires Option<T>");)
        } else {
            quote!(::core::assert!(depth <= 1, "nested options require #[json(three_state)]");)
        };
        let mut read = quote!(#decode::decode_field(value)?);
        let mut write = quote!(#encode::encode_field(&self.#ident,object,#key,#omit_none)?;);
        if bytes {
            read = quote!(#json::decode_binary::<#pad,#ty>(value,#base64)?);
            write = quote!(object.field(#key,&#json::binary(&self.#ident,#base64))?;);
        } else if pad {
            read = quote!(#json::padded_array(value)?);
        }
        let resolved = if let Some(n) = default {
            let wide = n.base10_parse::<u128>()?;
            let value = quote!(<#ty as #json::UnsignedDefault>::from_default(#wide));
            validate.extend(quote!(::core::assert!(#wide <= <#ty as #json::UnsignedDefault>::MAX,"JSON default exceeds field range");));
            if null_as_default {
                validate
                    .extend(quote!(::core::assert!(depth == 0,"null_as_default would lose None");));
                read = quote!(if value.starts_null() {value.null()?; #value} else {#read});
            }
            if omit_if_default {
                write = quote!(if self.#ident != #value {#write});
            }
            quote!(#slot.unwrap_or_else(|| #value))
        } else if required {
            quote!(#slot.ok_or_else(||object.missing(#key))?)
        } else {
            quote!(#slot.or_else(#decode::missing).ok_or_else(||object.missing(#key))?)
        };
        let check = quote!(const {let depth=#encode::OPTION_DEPTH; #validate};);
        if concrete {
            checks.extend(quote!({let depth=#encode::OPTION_DEPTH; #validate}));
        } else {
            writes.extend(check);
            declarations.extend(quote!(const {let depth=#decode::OPTION_DEPTH; #validate};));
        }
        declarations.extend(quote! {let mut #slot=::core::option::Option::None;});
        reads.extend(quote! {#key=>{#slot=::core::option::Option::Some(#read);},});
        writes.extend(write);
        init.extend(quote!(#ident:#resolved,));
    }
    Ok(Generated {
        checks,
        declarations,
        reads,
        writes,
        init,
    })
}

fn enumeration(
    item: &DeriveInput,
    data: &syn::DataEnum,
    rt: &Tokens,
    json: &Tokens,
) -> Result<Tokens> {
    if !item.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &item.generics,
            "use a concrete enum payload type",
        ));
    }
    let name = &item.ident;
    let mut writes = Tokens::new();
    let mut reads = Tokens::new();
    let mut fallback = None;
    let mut tags = BTreeSet::new();
    for v in &data.variants {
        let meta = macro_support::variant(v)?;
        let id = &v.ident;
        if let Some(discard) = meta.unknown {
            if fallback.is_some() {
                return Err(Error::new_spanned(v, "duplicate unknown fallback"));
            }
            if discard {
                writes.extend(
                    quote!(Self::#id=>Err(#json::EncodeError::Invalid("discarded unknown tag")),),
                );
                fallback = Some(quote!(Ok(Self::#id)));
            } else {
                writes.extend(quote!(Self::#id(raw)=>#json::Encode::encode(raw,out),));
                fallback = Some(quote!(Ok(Self::#id(data.preserve()))));
            }
            continue;
        }
        let tag = meta.tag;
        if !tags.insert(tag.clone()) {
            return Err(Error::new_spanned(v, "duplicate JSON tag"));
        }
        match &v.fields {
            syn::Fields::Unit => {
                writes.extend(quote!(Self::#id=>out.object(|o|o.field("type",#tag)),));
                reads.extend(quote!(#tag=>{data.unit()?;Ok(Self::#id)},));
            }
            syn::Fields::Unnamed(_) => {
                writes.extend(quote!(Self::#id(value)=>out.object(|o|{o.field("type",#tag)?;o.field("data",value)}),));
                reads.extend(quote!(#tag=>Ok(Self::#id(data.payload()?)),));
            }
            syn::Fields::Named(fields) => {
                let names: Vec<_> = fields
                    .named
                    .iter()
                    .map(|f| f.ident.as_ref().unwrap())
                    .collect();
                let types = fields.named.iter().map(|f| &f.ty);
                let keys = names.iter().map(|n| n.unraw().to_string());
                let locals: Vec<_> = (0..names.len()).map(|i| format_ident!("__v{i}")).collect();
                writes.extend(quote!(Self::#id{..}=>{
                    struct Payload<'a>(&'a #name);
                    impl #json::Encode for Payload<'_>{
                        fn encode(&self,out:#json::Encoder<'_>)->Result<(),#json::EncodeError>{
                            let #name::#id{#(#names:#locals),*}=self.0 else{unreachable!()};
                            out.object(|o|{#(#json::Encode::encode_field(#locals,o,#keys,true)?;)* Ok(())})
                        }
                    }
                    out.object(|o|{o.field("type",#tag)?;o.field("data",&Payload(self))})
                },));
                reads.extend(quote!(#tag=>{
                    #[#rt::codec(json)]
                    struct Payload{#(#names:#types),*}
                    let value:Payload=data.payload()?;
                    Ok(Self::#id{#(#names:value.#names),*})
                },));
            }
        }
    }
    let fallback = fallback.unwrap_or_else(|| quote!(Err(data.reject())));
    Ok(quote! {
        #item
        impl #json::Encode for #name {
            fn encode(&self,out:#json::Encoder<'_>)->::core::result::Result<(),#json::EncodeError>{
                match self {#writes}
            }
        }
        impl<'__codec_de> #json::Decode<'__codec_de> for #name{
            fn decode(input:#json::Decoder<'__codec_de,'_>)->::core::result::Result<Self,#json::DecodeError>{
                input.tagged(|tag,data|match tag{#reads _=>#fallback})
            }
        }
    })
}
