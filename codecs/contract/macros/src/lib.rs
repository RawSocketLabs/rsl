//! Generate a typed publication marker and request one schema derive.
#![forbid(unsafe_code)]

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::{DeriveInput, Error, LitInt, LitStr, Result, ext::IdentExt, parse::Parser};

/// Publish a named struct. Place above the codec and omit the schema derive.
#[proc_macro_attribute]
pub fn contract(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(args, input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// Publication options independent of field declarations.
#[derive(Default)]
struct Policy {
    /// Typed example inputs on the declaring enum or unsigned newtype.
    examples: Option<syn::Path>,

    /// Reject unknown tags.
    closed: bool,

    /// Replay guarantee.
    forward: Option<String>,

    /// Scratch-backed borrowing.
    scratch: bool,

    /// Declared byte capacity.
    bytes: Option<u64>,
}

fn options(args: TokenStream, policy: &mut Policy) -> Result<(u32, Option<String>, bool)> {
    let mut version = None;
    let mut published = None;
    let mut exclude = false;
    syn::meta::parser(|m| {
        if m.path.is_ident("version") && version.is_none() {
            let value = m.value()?.parse::<LitInt>()?.base10_parse::<u32>()?;
            if value == 0 {
                return Err(m.error("version must be positive"));
            }
            version = Some(value);
        } else if m.path.is_ident("name") && published.is_none() {
            let name = m.value()?.parse::<LitStr>()?.value();
            if name.trim().is_empty() {
                return Err(m.error("empty contract name"));
            }
            published = Some(name);
        } else if m.path.is_ident("examples") {
            if policy.examples.is_some() {
                return Err(m.error("duplicate examples"));
            }
            policy.examples = Some(m.value()?.parse()?);
        } else if m.path.is_ident("closed") && !policy.closed {
            policy.closed = true;
        } else if m.path.is_ident("scratch") && !policy.scratch {
            policy.scratch = true;
        } else if m.path.is_ident("forward") && policy.forward.is_none() {
            let mode = if m.input.peek(syn::Token![=]) {
                m.value()?.parse::<syn::LitStr>()?.value()
            } else {
                "value".into()
            };
            if !matches!(mode.as_str(), "value" | "exact") {
                return Err(m.error("expected value or exact"));
            }
            policy.forward = Some(mode);
        } else if m.path.is_ident("max_bytes") && policy.bytes.is_none() {
            let value = m.value()?.parse::<LitInt>()?.base10_parse::<u64>()?;
            if value == 0 {
                return Err(m.error("expected positive input capacity"));
            }
            policy.bytes = Some(value);
        } else if m.path.is_ident("exclude") && !exclude {
            m.parse_nested_meta(|format| {
                if !format.path.is_ident("json") || exclude {
                    return Err(format.error("expected json once"));
                }
                exclude = true;
                Ok(())
            })?;
            if !exclude {
                return Err(m.error("expected exclude(json)"));
            }
        } else {
            return Err(m.error("expected version, name or exclude(json) once"));
        }
        Ok(())
    })
    .parse(args)?;

    let version = version.ok_or_else(|| {
        Error::new(
            proc_macro2::Span::call_site(),
            "supply #[contract(version = 1)]",
        )
    })?;

    if let Some(path) = &policy.examples {
        if exclude {
            return Err(Error::new_spanned(path, "examples require JSON coverage"));
        }
    }
    Ok((version, published, exclude))
}

fn expand(args: TokenStream, item: TokenStream) -> Result<Tokens> {
    let mut policy = Policy::default();
    let (version, published, exclude) = options(args, &mut policy)?;
    let scratch = policy.scratch;
    let forward = policy
        .forward
        .clone()
        .map_or_else(|| quote!(None), |v| quote!(Some(#v)));
    let bytes = policy
        .bytes
        .map_or_else(|| quote!(None), |v| quote!(Some(#v)));
    let rt = macro_support::runtime("contract")?;
    let mut borrowed = None;
    let mut examples = quote!(::core::option::Option::None);
    let (declaration, vis, ty, alias) = if let Ok(alias) = syn::parse::<syn::ItemType>(item.clone())
    {
        check_alias(&alias, &policy)?;
        borrowed = Some(*alias.ty.clone());
        (quote!(#alias), alias.vis, alias.ident, true)
    } else {
        let mut input: DeriveInput = syn::parse(item)?;
        if !input.generics.params.is_empty() {
            return Err(Error::new_spanned(
                input.generics,
                "publish concrete uses with a type alias",
            ));
        }
        if input
            .attrs
            .iter()
            .any(|a| a.path().is_ident("__schema_json"))
        {
            return Err(Error::new_spanned(
                &input.ident,
                "place #[contract(...)] above #[codec(json)]",
            ));
        }
        if macro_support::derives_schema(&input.attrs) {
            return Err(Error::new_spanned(
                &input.ident,
                "#[contract] already derives Schema",
            ));
        }

        check_fields(&mut input, policy.closed)?;
        if let Some(path) = &policy.examples {
            examples = parser_examples(path, &input, &rt, policy.closed)?;
        }
        let at = input
            .attrs
            .iter()
            .position(|a| a.path().is_ident("schema"))
            .unwrap_or(input.attrs.len());
        input
            .attrs
            .insert(at, syn::parse_quote!(#[derive(#rt::schema::Schema)]));
        input
            .attrs
            .push(syn::parse_quote!(#[__schema_path(#rt::schema)]));
        if policy.closed {
            input.attrs.push(syn::parse_quote!(#[__contract_closed]));
        }
        if macro_support::newtype_options(&input)?.0.is_none() {
            let owner = published
                .clone()
                .unwrap_or_else(|| input.ident.unraw().to_string());
            input.attrs.push(syn::parse_quote!(#[schema(owner=#owner)]));
        }
        (quote!(#input), input.vis, input.ident, false)
    };
    let methods = methods(&policy, &ty, borrowed, exclude)?;
    let name = published.unwrap_or_else(|| ty.unraw().to_string());
    let marker = format_ident!("{}Contract", ty.unraw());
    let coverage = if exclude {
        quote!(&[])
    } else {
        quote!(<#ty as #rt::schema::Schema>::REPRESENTATIONS)
    };
    Ok(quote! {
        #declaration
        #[doc="Typed publication marker for the annotated struct."]
        #vis struct #marker;
        impl #marker{
            #methods
            #[doc="Export the compiled schema and the wire promises of this release."]
            #[must_use]
            #vis fn descriptor()->#rt::Descriptor{
                #rt::Descriptor{examples:#examples,alias:#alias,name:#name,version:#version,forwarding:#forward,scratch:#scratch,max_bytes:#bytes,graph:<#ty as #rt::schema::Schema>::schema(),covered:#coverage}
            }
        }
    })
}

fn check_alias(alias: &syn::ItemType, policy: &Policy) -> Result<()> {
    if !alias.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &alias.generics,
            "publish a concrete type alias",
        ));
    }
    if policy.examples.is_some() {
        return Err(Error::new_spanned(
            alias,
            "declare examples on the underlying type",
        ));
    }
    if policy.closed {
        return Err(Error::new_spanned(
            alias,
            "declare the unknown policy on the enum",
        ));
    }
    Ok(())
}

/// Bind the publisher's wire reader and an independent expected-value representation.
fn parser_examples(
    path: &syn::Path,
    input: &DeriveInput,
    rt: &Tokens,
    closed: bool,
) -> Result<Tokens> {
    let ty = &input.ident;
    let wire = macro_support::runtime("codec")?;
    let (mapping, prepare, encode, compare) = if closed {
        (
            quote! {
                const _: () = ::core::assert!(::core::matches!(
                    <#ty as #rt::schema::Schema>::REPRESENTATIONS,
                    [#rt::schema::Representation::JsonExternal { from_str: true, .. }]
                ), "examples require #[codec(json, external, from_str)]");
            },
            quote! {
                let encoded = #wire::json::encode(input).map_err(|_| "could not encode example")?;
                let bytes = encoded.as_slice();
            },
            quote!(#wire::json::encode),
            quote! {
                let value = #wire::json::decode::<#ty>(object.as_bytes())
                    .map_err(|_| "expected object unreadable")?;
                actual == value
            },
        )
    } else {
        let inner = macro_support::unsigned_inner(input).map_err(|_| {
            Error::new_spanned(
                path,
                "examples require a closed external enum or unsigned newtype",
            )
        })?;
        (
            quote! {
                const _: () = ::core::assert!(::core::matches!(
                    <#ty as #rt::schema::Schema>::REPRESENTATIONS,
                    [#rt::schema::Representation::JsonUnsigned]
                ), "scalar examples require #[codec(via = unsigned)]");
            },
            quote! {
                let bytes = input.as_bytes();
                #wire::json::decode::<#inner>(bytes).map_err(|_| "expected one unsigned JSON integer in range")?;
            },
            quote!(|value| #wire::json::encode(&value.0)),
            quote! {
                let value = #wire::json::decode::<#inner>(object.as_bytes())
                    .map_err(|_| "expected integer unreadable")?;
                actual.0 == value
            },
        )
    };
    Ok(quote! {{
        #mapping
        ::core::option::Option::Some(#rt::ParserExamples {
            freeze: || #rt::ParserExamples::encode::<#ty, _>(
                ::core::convert::AsRef::as_ref(&#path), #encode,
            ),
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
        })
    }})
}

fn check_fields(input: &mut DeriveInput, closed: bool) -> Result<()> {
    if closed && !matches!(input.data, syn::Data::Enum(_)) {
        return Err(Error::new_spanned(&input.ident, "closed requires an enum"));
    }
    if let syn::Data::Enum(data) = &input.data {
        let mut fallback = false;
        for variant in &data.variants {
            let meta = macro_support::variant(variant)?;
            if meta.unknown.is_some() {
                fallback = true;
            } else if meta.id.is_none() {
                return Err(Error::new_spanned(
                    variant,
                    "published variants require #[variant(id = ...)]",
                ));
            }
        }
        if closed == fallback {
            return Err(Error::new_spanned(
                &input.ident,
                "choose closed or an explicit unknown fallback",
            ));
        }
    } else if matches!(&input.data,syn::Data::Struct(s) if matches!(s.fields,syn::Fields::Unnamed(_)))
    {
        macro_support::unsigned_inner(input)?;
    } else {
        for field in &macro_support::fields(input)?.named {
            if macro_support::field_options(&field.attrs)?.id.is_none() {
                return Err(Error::new_spanned(
                    field,
                    "published fields require #[field(id = ...)]",
                ));
            }
        }
    }
    Ok(())
}

fn methods(
    policy: &Policy,
    name: &syn::Ident,
    alias: Option<syn::Type>,
    excluded: bool,
) -> Result<Tokens> {
    if policy.forward.is_none() && !policy.scratch && policy.bytes.is_none() {
        return Ok(Tokens::new());
    }
    if excluded {
        return Err(Error::new_spanned(
            name,
            "JSON guarantees require JSON coverage",
        ));
    }
    let rt = macro_support::runtime("codec")?;
    let mut target = alias.unwrap_or_else(|| syn::parse_quote!(#name));
    if let syn::Type::Path(path) = &mut target {
        for seg in &mut path.path.segments {
            if let syn::PathArguments::AngleBracketed(args) = &mut seg.arguments {
                for arg in &mut args.args {
                    if let syn::GenericArgument::Lifetime(lt) = arg {
                        *lt = syn::parse_quote!('__input);
                    }
                }
            }
        }
    }
    let (scratch, arg) = if policy.scratch {
        (quote!(,scratch:&'__input mut [u8]), quote!(Some(scratch)))
    } else {
        (quote!(), quote!(None))
    };
    let capacity = policy
        .bytes
        .map(|n| quote!(limits.input_bytes=const {assert!(#n<=usize::MAX as u64);#n as usize};));
    Ok(quote! {
        /// Validate and retain the published input under its declared limits.
        ///
        /// # Errors
        /// Rejects malformed messages and exhausted resources.
        pub fn capture<'__input>(input:&'__input [u8] #scratch)->::core::result::Result<#rt::json::Capture<'__input,#target>,#rt::json::DecodeError>{
            let mut limits=#rt::json::Limits::default();
            #capacity
            limits.capture(input,#arg)
        }
    })
}
