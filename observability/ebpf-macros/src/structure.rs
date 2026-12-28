//! Statics that fill in a kernel structure: functions and settings by member.

use proc_macro2::TokenStream as Tokens;
use quote::{quote, quote_spanned};
use syn::ext::IdentExt;
use syn::spanned::Spanned;
use syn::{Error, Expr, ExprLit, ExprPath, FieldValue, Ident, ItemStatic, Lit, Member, Path, Type};

use crate::export::{declaration, distinct, on_bpf};

/// Kinds of a value. The runtime crate has the same numbers in its module
/// `structure` and describes the format there.
const FUNCTION: u8 = 1;
const INTEGER: u8 = 2;
const TEXT: u8 = 3;

/// Bytes of an integer in the record.
const INTEGER_BYTES: usize = 16;

/// The record as slices that a constant function joins.
#[derive(Default)]
struct Record {
    /// Expressions of type `&[u8]`.
    parts: Vec<Tokens>,

    /// Sum of their lengths.
    length: usize,

    /// Items that the compiler checks and drops.
    checks: Vec<Tokens>,
}

impl Record {
    /// Bytes that the macro already knows.
    fn bytes(&mut self, bytes: &[u8]) {
        let literal = proc_macro2::Literal::byte_string(bytes);
        self.length += bytes.len();
        self.parts.push(quote!(#literal));
    }

    /// A name with its length in front.
    fn name(&mut self, name: &Ident) -> syn::Result<()> {
        let text = name.unraw().to_string();
        let length = u8::try_from(text.len())
            .map_err(|_| Error::new(name.span(), "the name is longer than 255 bytes"))?;
        self.bytes(&[&[length], text.as_bytes()].concat());
        Ok(())
    }

    fn member(&mut self, field: &FieldValue) -> syn::Result<()> {
        if let Some(attribute) = field.attrs.first() {
            let reason = "a member cannot have attributes: put #[cfg] on the static";
            return Err(Error::new_spanned(attribute, reason));
        }
        let Member::Named(name) = &field.member else {
            return Err(Error::new_spanned(&field.member, "expected a name"));
        };
        let value = ungrouped(&field.expr);
        if let Some(text) = text(value) {
            let length = u16::try_from(text.len())
                .map_err(|_| Error::new_spanned(value, "the text is too long"))?;
            self.bytes(&[TEXT]);
            self.name(name)?;
            self.bytes(&length.to_le_bytes());
            self.bytes(&text);
        } else if let Some((path, function)) = function(value) {
            self.bytes(&[FUNCTION]);
            self.name(name)?;
            self.name(function)?;

            // Without this, a wrong name would only fail on the host.
            let span = path.span();
            self.checks.push(quote_spanned! {span=>
                const _: unsafe extern "C" fn(*const u8) -> u64 = #path;
            });
        } else {
            self.bytes(&[INTEGER]);
            self.name(name)?;
            self.length += INTEGER_BYTES;
            self.parts
                .push(quote_spanned!(value.span()=> &((#value) as i128).to_le_bytes()));
        }
        Ok(())
    }
}

/// An expression that passed through another macro arrives in a group.
fn ungrouped(expr: &Expr) -> &Expr {
    match expr {
        Expr::Group(group) => ungrouped(&group.expr),
        _ => expr,
    }
}

/// Bytes of a string literal of any kind.
fn text(expr: &Expr) -> Option<Vec<u8>> {
    let Expr::Lit(ExprLit { lit, .. }) = expr else {
        return None;
    };
    match lit {
        Lit::Str(text) => Some(text.value().into_bytes()),
        Lit::ByteStr(text) => Some(text.value()),
        Lit::CStr(text) => Some(text.value().into_bytes()),
        _ => None,
    }
}

/// A path to a function. Only the spelling tells it from a constant, and
/// the compiler warns about a constant with small letters.
fn function(expr: &Expr) -> Option<(&Path, &Ident)> {
    let Expr::Path(ExprPath { path, .. }) = expr else {
        return None;
    };
    let name = &path.segments.last()?.ident;
    let small = name.to_string().contains(|c: char| c.is_ascii_lowercase());
    small.then_some((path, name))
}

/// Name of the kernel's structure.
fn kind(ty: &Type) -> Option<&Ident> {
    match ty {
        Type::Group(group) => kind(&group.elem),
        Type::Path(path) if path.qself.is_none() => path.path.get_ident(),
        _ => None,
    }
}

pub(crate) fn expand(name: &str, arguments: Tokens, item: Tokens) -> syn::Result<Tokens> {
    let ItemStatic {
        attrs,
        vis,
        ident,
        ty,
        expr,
        ..
    } = declaration(name, arguments, item)?;
    let kind = kind(&ty)
        .ok_or_else(|| Error::new_spanned(&ty, "expected the name of a kernel structure"))?;
    let Expr::Struct(value) = ungrouped(&expr) else {
        let reason = format!("expected the members, such as `{kind} {{ name: \"mine\" }}`");
        return Err(Error::new_spanned(&expr, reason));
    };
    if !value.path.is_ident(kind) {
        let reason = format!("the type of the static is `{kind}`");
        return Err(Error::new_spanned(&value.path, reason));
    }
    if let Some(dots) = &value.dot2_token {
        let reason = "members that are left out are zero, so leave this out too";
        return Err(Error::new_spanned(dots, reason));
    }

    let mut record = Record::default();
    record.name(kind)?;
    for field in &value.fields {
        record.member(field)?;
    }
    let Record {
        parts,
        length,
        checks,
    } = record;
    let section = ".struct_ops.rsl";
    distinct(&ident, section)?;
    Ok(on_bpf(
        name,
        &quote! {
            #(#attrs)*
            #[unsafe(no_mangle)]
            #[unsafe(link_section = #section)]
            #[allow(clippy::cast_lossless, clippy::unnecessary_cast, trivial_numeric_casts)]
            #vis static #ident: [u8; #length] = {
                #(#checks)*
                rsl_ebpf::producer::declare_structure(&[#(#parts),*])
            };
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expanded(item: Tokens) -> Result<String, String> {
        expand("struct_ops", Tokens::new(), item)
            .map(|tokens| tokens.to_string())
            .map_err(|error| error.to_string())
    }

    #[test]
    fn members_become_a_record_with_checked_functions() {
        let source = expanded(quote! {
            /// Mine.
            pub static RENO: tcp_congestion_ops = tcp_congestion_ops {
                ssthresh: module::threshold,
                undo_cwnd,
                name: "ab",
                flags: FLAGS | 1,
            };
        })
        .unwrap();
        for part in [
            // The name takes 19 bytes and the members 20, 21, 10 and 23.
            "[u8 ; 93usize]",
            r#"b"\x12tcp_congestion_ops""#,
            r#"b"\tthreshold""#,
            r#"b"\x02\0" , b"ab""#,
            "(FLAGS | 1) as i128",
            "= module :: threshold ;",
            "= undo_cwnd ;",
            r#"link_section = ".struct_ops.rsl""#,
            r#"doc = r" Mine.""#,
        ] {
            assert!(source.contains(part), "{part} in {source}");
        }
    }

    #[test]
    fn anything_but_plain_members_is_refused() {
        for (item, reason) in [
            (
                quote!(
                    static A: a::b = b {};
                ),
                "name of a kernel structure",
            ),
            (
                quote!(
                    static A: b = 3;
                ),
                "expected the members",
            ),
            (
                quote!(
                    static A: b = c {};
                ),
                "the type of the static is `b`",
            ),
            (
                quote!(
                    static A: b = b { ..zero() };
                ),
                "leave this out",
            ),
            (
                quote!(
                    static A: b = b { 0: 1 };
                ),
                "expected a name",
            ),
            (
                quote!(
                    static A: b = b {
                        #[cfg(x)]
                        y: 1,
                    };
                ),
                "attributes",
            ),
            (
                quote!(
                    static mut A: b = b {};
                ),
                "immutable static",
            ),
        ] {
            let error = expanded(item).unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
        let sleepable = expand(
            "struct_ops",
            quote!(sleepable),
            quote!(
                static A: b = b {};
            ),
        );
        assert!(sleepable.is_err());
    }
}
