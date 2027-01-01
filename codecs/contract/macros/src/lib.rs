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

fn options(args: TokenStream) -> Result<(u32, Option<String>, bool)> {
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

    Ok((version, published, exclude))
}

fn expand(args: TokenStream, item: TokenStream) -> Result<Tokens> {
    let (version, published, exclude) = options(args)?;
    let rt = macro_support::runtime("contract")?;
    let (declaration, vis, ty, alias) = if let Ok(alias) = syn::parse::<syn::ItemType>(item.clone())
    {
        if !alias.generics.params.is_empty() {
            return Err(Error::new_spanned(
                alias.generics,
                "publish a concrete type alias",
            ));
        }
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

        if matches!(&input.data,syn::Data::Struct(s) if matches!(s.fields,syn::Fields::Unnamed(_)))
        {
            macro_support::unsigned_inner(&input)?;
        } else {
            for field in &macro_support::fields(&mut input)?.named {
                if macro_support::field_options(&field.attrs)?.id.is_none() {
                    return Err(Error::new_spanned(
                        field,
                        "published fields require #[field(id = ...)]",
                    ));
                }
            }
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
        if macro_support::newtype_options(&input)?.0.is_none() {
            let owner = published
                .clone()
                .unwrap_or_else(|| input.ident.unraw().to_string());
            input.attrs.push(syn::parse_quote!(#[schema(owner=#owner)]));
        }
        (quote!(#input), input.vis, input.ident, false)
    };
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
            #[doc="Export the compiled schema and the wire promises of this release."]
            #[must_use]
            #vis fn descriptor()->#rt::Descriptor{
                #rt::Descriptor{alias:#alias,name:#name,version:#version,graph:<#ty as #rt::schema::Schema>::schema(),covered:#coverage}
            }
        }
    })
}
