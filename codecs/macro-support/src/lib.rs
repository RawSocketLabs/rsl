//! Host-only helpers for the serialization attribute and derive macros.
#![forbid(unsafe_code)]

use proc_macro_crate::{FoundCrate, crate_name};
use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote};
use syn::{Attribute, Data, DeriveInput, Error, Fields, FieldsNamed, LitInt, Result};

/// Resolve a direct dependency, including Cargo aliases.
///
/// # Errors
/// Reports a missing dependency at the invocation.
pub fn runtime(package: &str) -> Result<TokenStream> {
    let name = match crate_name(package).map_err(|e| Error::new(Span::call_site(), e))? {
        FoundCrate::Itself => package.to_owned(),
        FoundCrate::Name(name) => name,
    };
    let ident = format_ident!("{name}");
    Ok(quote!(::#ident))
}

/// Return the named fields supported by current declarations.
///
/// # Errors
/// Rejects unsupported shapes before code generation.
pub fn fields(input: &mut DeriveInput) -> Result<&mut FieldsNamed> {
    if input
        .generics
        .params
        .iter()
        .any(|p| !matches!(p, syn::GenericParam::Type(_)))
    {
        return Err(Error::new_spanned(
            &input.generics,
            "only type parameters are supported",
        ));
    }
    if let Data::Struct(data) = &mut input.data {
        if let Fields::Named(fields) = &mut data.fields {
            return Ok(fields);
        }
    }
    Err(Error::new_spanned(
        &input.ident,
        "expected a struct with named fields",
    ))
}

/// Field annotations shared between schema and publication checks.
#[derive(Default)]
pub struct FieldOptions {
    /// Stable number with the location needed for diagnostics.
    pub id: Option<(u32, Span)>,

    /// Physical unit, preserved verbatim.
    pub unit: Option<syn::LitStr>,
}

/// Parse field metadata without interpreting wire attributes.
///
/// # Errors
/// Reports malformed or repeated IDs and unsupported field options.
pub fn field_options(attrs: &[Attribute]) -> Result<FieldOptions> {
    let mut options = FieldOptions::default();
    for attr in attrs.iter().filter(|a| a.path().is_ident("field")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("unit") {
                if options.unit.is_some() {
                    return Err(meta.error("duplicate unit annotation"));
                }
                let lit = meta.value()?.parse::<syn::LitStr>()?;
                if lit.value().trim().is_empty() {
                    return Err(Error::new(lit.span(), "unit cannot be empty"));
                }
                options.unit = Some(lit);
            } else if meta.path.is_ident("id") {
                if options.id.is_some() {
                    return Err(meta.error("duplicate id annotation"));
                }
                let lit: LitInt = meta.value()?.parse()?;
                if !matches!(lit.suffix(), "" | "u32") {
                    return Err(Error::new(lit.span(), "expected a u32 field ID"));
                }
                options.id = Some((lit.base10_parse()?, lit.span()));
            } else {
                return Err(meta.error("expected id or unit"));
            }
            Ok(())
        })?;
    }
    Ok(options)
}

/// Detect a schema derive by its final path component, including re-exports.
#[must_use]
pub fn derives_schema(attrs: &[Attribute]) -> bool {
    attrs
        .iter()
        .filter(|a| a.path().is_ident("derive"))
        .any(|attr| {
            attr.parse_args_with(
                syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
            )
            .is_ok_and(|paths| {
                paths
                    .iter()
                    .any(|p| p.segments.last().is_some_and(|s| s.ident == "Schema"))
            })
        })
}
