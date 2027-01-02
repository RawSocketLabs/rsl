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
        .any(|p| matches!(p, syn::GenericParam::Const(_)))
    {
        return Err(Error::new_spanned(
            &input.generics,
            "only type and lifetime parameters are supported",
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

/// Unsigned primitive of a concrete, single-field tuple struct.
///
/// # Errors
/// Rejects generic or non-unsigned wrappers.
pub fn unsigned_inner(input: &DeriveInput) -> Result<&syn::Ident> {
    if let Data::Struct(data) = &input.data {
        if let Fields::Unnamed(fields) = &data.fields {
            if fields.unnamed.len() == 1 && input.generics.params.is_empty() {
                let field = &fields.unnamed[0];
                if let Some(attr) = field
                    .attrs
                    .iter()
                    .find(|a| a.path().is_ident("field") || a.path().is_ident("schema"))
                {
                    return Err(Error::new_spanned(
                        attr,
                        "place schema bounds on the newtype, its inner value has no field mapping",
                    ));
                }
                if let syn::Type::Path(path) = &field.ty {
                    if let Some(id) = path.path.get_ident() {
                        if matches!(
                            id.to_string().as_str(),
                            "u8" | "u16" | "u32" | "u64" | "u128"
                        ) {
                            return Ok(id);
                        }
                    }
                }
            }
        }
    }
    Err(Error::new_spanned(
        &input.ident,
        "expected a concrete newtype wrapping an unsigned primitive",
    ))
}

/// Parse a declared unsigned minimum and optional stable owner.
///
/// # Errors
/// Rejects duplicate or unrecognized annotations and suffixed bounds.
pub fn newtype_options(input: &DeriveInput) -> Result<(Option<syn::LitStr>, Option<u128>)> {
    schema_options(input).map(|(owner, minimum, _)| (owner, minimum))
}

/// Parse the stable owner, unsigned minimum and explicit closed enum policy.
///
/// # Errors
/// Rejects invalid, misplaced or duplicate schema options.
pub fn schema_options(input: &DeriveInput) -> Result<(Option<syn::LitStr>, Option<u128>, bool)> {
    if let Data::Struct(data) = &input.data {
        for field in &data.fields {
            if let Some(attr) = field.attrs.iter().find(|a| a.path().is_ident("schema")) {
                return Err(Error::new_spanned(attr, "place #[schema(...)] on the type"));
            }
        }
    }
    let mut owner = None;
    let mut minimum = None;
    let mut closed = false;
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("schema")) {
        attr.parse_nested_meta(|m| {
            if m.path.is_ident("owner") && owner.is_none() {
                owner = Some(m.value()?.parse()?);
            } else if m.path.is_ident("closed") {
                if !matches!(input.data, Data::Enum(_)) {
                    return Err(m.error("closed requires an enum"));
                }
                if closed {
                    return Err(m.error("duplicate closed policy"));
                }
                closed = true;
            } else if m.path.is_ident("min") && minimum.is_none() {
                let n = m.value()?.parse::<LitInt>()?;
                if !n.suffix().is_empty() {
                    return Err(m.error("use an unsuffixed minimum"));
                }
                let value = n.base10_parse::<u128>()?;
                let width = unsigned_inner(input)?.to_string()[1..]
                    .parse::<u32>()
                    .map_err(|_| m.error("invalid unsigned width"))?;
                if width < 128 && value >= 1u128 << width {
                    return Err(m.error("minimum exceeds unsigned range"));
                }
                minimum = Some(value);
            } else {
                return Err(m.error("expected one owner or min"));
            }
            Ok(())
        })?;
    }
    Ok((owner, minimum, closed))
}

/// Variant metadata shared by the codec and logical schema.
pub struct Variant {
    /// Permanent identity within the enum.
    pub id: Option<u32>,

    /// Decoded tag independent of the Rust name.
    pub tag: String,

    /// Fallback, true for explicit discard.
    pub unknown: Option<bool>,
}

/// Resolve one adjacent-tag variant.
///
/// # Errors
/// Reject conflicting metadata and unsupported payload shapes.
pub fn variant(v: &syn::Variant) -> Result<Variant> {
    use syn::ext::IdentExt;
    let mut id = None;
    let mut tag = None;
    let mut unknown = None;
    for attr in &v.attrs {
        if attr.path().is_ident("variant") {
            attr.parse_nested_meta(|m| {
                if m.path.is_ident("id") && id.is_none() {
                    id = Some(m.value()?.parse::<LitInt>()?.base10_parse()?);
                } else if m.path.is_ident("tag") && tag.is_none() {
                    tag = Some(m.value()?.parse::<syn::LitStr>()?.value());
                } else {
                    return Err(m.error("expected id or tag once"));
                }
                Ok(())
            })?;
        } else if attr.path().is_ident("unknown") {
            if unknown.is_some() {
                return Err(Error::new_spanned(attr, "duplicate fallback"));
            }
            unknown = Some(if matches!(attr.meta, syn::Meta::Path(_)) {
                false
            } else {
                if attr.parse_args::<syn::Ident>()? != "discard" {
                    return Err(Error::new_spanned(attr, "expected discard"));
                }
                true
            });
        }
    }
    if let Some(discard) = unknown {
        if id.is_some()
            || tag.is_some()
            || !matches!(
                (&v.fields, discard),
                (Fields::Unit, true) | (Fields::Unnamed(_), false)
            )
        {
            return Err(Error::new_spanned(
                v,
                "expected #[unknown(discard)] Unknown or #[unknown] Unknown(json::Unknown)",
            ));
        }
    }
    if matches!(&v.fields,Fields::Unnamed(f) if f.unnamed.len()!=1) {
        return Err(Error::new_spanned(v, "expected one payload"));
    }
    for field in &v.fields {
        if field.attrs.iter().any(|a| {
            a.path().is_ident("json")
                || a.path().is_ident("codec")
                || a.path().is_ident("schema")
                || (field.ident.is_none() && a.path().is_ident("field"))
        }) {
            return Err(Error::new_spanned(
                field,
                "use a named payload type for field overrides",
            ));
        }
    }
    Ok(Variant {
        id,
        tag: tag.unwrap_or_else(|| v.ident.unraw().to_string()),
        unknown,
    })
}
