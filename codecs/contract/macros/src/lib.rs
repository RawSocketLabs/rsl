//! Generate a typed publication marker and request one schema derive.
#![forbid(unsafe_code)]

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::{DeriveInput, Error, LitInt, LitStr, Result, ext::IdentExt, parse::Parser};

/// Publish a named struct. Place above the codec and omit the schema derive.
#[proc_macro_attribute]
pub fn contract(args: TokenStream, input: TokenStream) -> TokenStream {
    expand(args, syn::parse(input))
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

fn expand(args: TokenStream, item: Result<DeriveInput>) -> Result<Tokens> {
    let mut input = item?;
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
    let version = version
        .ok_or_else(|| Error::new_spanned(&input.ident, "supply #[contract(version = 1)]"))?;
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
    let rt = macro_support::runtime("contract")?;
    let mut checks = Tokens::new();
    for field in &macro_support::fields(&mut input)?.named {
        if macro_support::field_options(&field.attrs)?.id.is_none() {
            return Err(Error::new_spanned(
                field,
                "published fields require #[field(id = ...)]",
            ));
        }
        let field_ty = &field.ty;
        checks.extend(quote!{
            const _:()=::core::assert!(::core::matches!(<#field_ty as #rt::schema::Schema>::KIND,#rt::schema::Kind::Unsigned(_)), "published fields currently require unsigned scalar schemas");
        });
    }
    let vis = &input.vis;
    let ty = &input.ident;
    let name = published.unwrap_or_else(|| ty.unraw().to_string());
    let marker = format_ident!("{}Contract", ty.unraw());
    let coverage = if exclude {
        quote!(&[])
    } else {
        quote!(<#ty as #rt::schema::Schema>::REPRESENTATIONS)
    };
    input
        .attrs
        .push(syn::parse_quote!(#[derive(#rt::schema::Schema)]));
    input
        .attrs
        .push(syn::parse_quote!(#[__schema_path(#rt::schema)]));
    Ok(quote! {
        #input
        #checks
        #[doc="Typed publication marker for the annotated struct."]
        #vis struct #marker;
        impl #marker{
            #[doc="Export the compiled schema and the wire promises of this release."]
            #[must_use]
            #vis fn descriptor()->#rt::Descriptor{
                #rt::Descriptor{name:#name,version:#version,graph:<#ty as #rt::schema::Schema>::schema(),covered:#coverage}
            }
        }
    })
}
