//! Validation and shared code generation for collection fields.
use crate::{
    fields::{Count, Field},
    options::{Kind, set},
};
use proc_macro2::TokenStream as Tokens;
use quote::quote;
use syn::{Expr, Result, Type, meta::ParseNestedMeta};

/// Representation of one collection.
#[derive(Default, PartialEq, Eq, Clone, Copy)]
pub(super) enum Format {
    /// Repeated child elements.
    #[default]
    Children,

    /// Joined scalar items.
    List,

    /// Base64 bytes.
    Base64,

    /// Hexadecimal bytes.
    Hex,
}

/// Directives independent of the Rust container.
#[derive(Default)]
pub(super) struct Sequence {
    /// Selected wire representation.
    pub format: Format,

    /// Explicit list separator.
    separator: Option<Expr>,

    /// Maximum items per group.
    size: Option<Expr>,

    /// Required group count.
    chunks: Option<Expr>,

    /// Minimum total item count.
    min: Option<Expr>,

    /// Maximum total item count.
    max: Option<Expr>,

    /// Exact total item count.
    len: Option<Expr>,

    /// Field-local name of a wrapped item.
    pub item: Option<Expr>,
}

fn number(e: &Expr) -> Option<usize> {
    if let Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Int(i),
        ..
    }) = e
    {
        i.base10_parse().ok()
    } else {
        None
    }
}

impl Sequence {
    pub(super) fn parse(&mut self, m: &ParseNestedMeta<'_>) -> Result<bool> {
        let p = &m.path;
        if p.is_ident("list") || p.is_ident("base64") || p.is_ident("hex") {
            if self.format != Format::Children {
                return Err(m.error("choose one collection representation"));
            }
            self.format = if p.is_ident("list") {
                if m.input.peek(syn::token::Paren) {
                    m.parse_nested_meta(|inner| {
                        if !inner.path.is_ident("separator") {
                            return Err(inner.error("expected separator"));
                        }
                        set(&mut self.separator, &inner)?;
                        if let Some(Expr::Lit(syn::ExprLit {
                            lit: syn::Lit::Str(v),
                            ..
                        })) = &self.separator
                            && v.value().is_empty()
                        {
                            return Err(inner.error("separator cannot be empty"));
                        }
                        Ok(())
                    })?;
                }
                Format::List
            } else if p.is_ident("hex") {
                Format::Hex
            } else {
                Format::Base64
            };
            return Ok(true);
        }
        let target = if p.is_ident("min") {
            &mut self.min
        } else if p.is_ident("max") {
            &mut self.max
        } else if p.is_ident("len") {
            &mut self.len
        } else if p.is_ident("chunk_size") {
            &mut self.size
        } else if p.is_ident("chunks") {
            &mut self.chunks
        } else if p.is_ident("item") {
            &mut self.item
        } else {
            return Ok(false);
        };
        set(target, m)?;
        Ok(true)
    }

    pub(super) fn active(&self) -> bool {
        self.format != Format::Children
            || self.item.is_some()
            || self.min.is_some()
            || self.max.is_some()
            || self.len.is_some()
            || self.size.is_some()
            || self.chunks.is_some()
    }

    pub(super) fn validate(
        &self,
        ty: &Type,
        kind: Kind,
        collection: bool,
        optional: bool,
    ) -> Result<()> {
        let err = |msg| Err(syn::Error::new_spanned(ty, msg));
        if !collection {
            return if self.active() {
                err("expected a Vec or array field")
            } else {
                Ok(())
            };
        }
        if self.len.is_some() && (self.min.is_some() || self.max.is_some()) {
            return err("len conflicts with min or max");
        }
        if let (Some(min), Some(max)) = (
            self.min.as_ref().and_then(number),
            self.max.as_ref().and_then(number),
        ) && min > max
        {
            return err("min exceeds max");
        }
        if self.size.is_some() && self.chunks.is_some() {
            return err("choose either chunk_size or chunks");
        }
        if let Some(n) = self.size.as_ref().or(self.chunks.as_ref())
            && (number(n) == Some(0)
                || kind != Kind::Child
                || self.format != Format::List
                || optional)
        {
            return err("chunking requires a positive size and a non-optional list child");
        }
        if self.item.is_some() && kind != Kind::Wrapped {
            return err("item requires wrapped");
        }
        if self.format == Format::Children {
            if matches!(kind, Kind::Text | Kind::Attribute) || optional && kind != Kind::Wrapped {
                return err("use list, binary encoding or a named wrapper");
            }
        } else if matches!(kind, Kind::Wrapped | Kind::Element) {
            return err("lexical collections require a named child, attribute or text");
        }
        if optional && kind == Kind::Text {
            return err("optional text cannot distinguish absence");
        }
        Ok(())
    }

    pub(super) fn separator(&self) -> Tokens {
        self.separator
            .as_ref()
            .map_or_else(|| quote!(None), |s| quote!(Some(#s)))
    }
    pub(super) fn binary(&self, x: &Tokens) -> Tokens {
        if self.format == Format::Hex {
            quote!(#x::__private::Binary::Hex)
        } else {
            quote!(#x::__private::Binary::Base64)
        }
    }
}

impl Field {
    pub(super) fn limits(&self, x: &Tokens) -> Tokens {
        let seq = &self.opts.sequence;
        let lo = seq
            .len
            .as_ref()
            .or(seq.min.as_ref())
            .map_or_else(|| quote!(0usize), |e| quote!(#e));
        let mut hi = seq
            .len
            .as_ref()
            .or(seq.max.as_ref())
            .map_or_else(|| quote!(usize::MAX), |e| quote!(#e));
        if let Some(n) = &self.array {
            hi = quote!(::core::cmp::min(#hi,#n));
        }
        let group = if let Some(n) = &seq.size {
            quote!(Size(#n))
        } else if let Some(n) = &seq.chunks {
            quote!(Count(#n))
        } else {
            quote!(Single)
        };
        quote!(#x::__private::Bounds{min:#lo,max:#hi,groups:#x::__private::Groups::#group})
    }

    pub(super) fn valid(&self, x: &Tokens, value: &Tokens) -> Tokens {
        let bounds = self.limits(x);
        if self.count == Count::Optional {
            quote!((#value).as_ref().is_none_or(|v|(#bounds).accepts(v.len())))
        } else {
            quote!((#bounds).accepts((#value).len()))
        }
    }

    pub(super) fn write_collection(&self, x: &Tokens, var: &syn::Ident) -> Tokens {
        let name = self.opts.name(x, &self.id, false);
        let bounds = self.limits(x);
        let seq = &self.opts.sequence;
        let write = if seq.format == Format::Children {
            match self.opts.kind {
                Kind::Element => quote!(for item in items {
                    __xml_out.child(item)?;
                }),
                Kind::Wrapped => {
                    if let Some(local) = &seq.item {
                        if let Some(mode) = self.opts.boolean_output() {
                            quote!(__xml_out.element(#name,&#x::__private::NamedBooleans(#x::Name::new((#name).namespace,#local),items,#mode))?;)
                        } else {
                            quote!(__xml_out.element(#name,&#x::__private::NamedItems(#x::Name::new((#name).namespace,#local),items))?;)
                        }
                    } else {
                        quote!(__xml_out.element(#name,&#x::__private::Wrapped(items))?;)
                    }
                }
                _ => {
                    if let Some(mode) = self.opts.boolean_output() {
                        quote!(for item in items{__xml_out.value(#name,#x::Boolean::spelling(#mode,*item))?;})
                    } else {
                        quote!(for item in items{__xml_out.element(#name,item)?;})
                    }
                }
            }
        } else {
            let emit = match self.opts.kind {
                Kind::Text => quote!(#x::XmlEncode::xml_encode(&text, __xml_out)),
                Kind::Attribute => quote!(__xml_out.attribute(#name,text)),
                _ => quote!(__xml_out.element(#name,&text)),
            };
            if seq.format == Format::List {
                let sep = seq.separator();
                let emit = if self.opts.kind == Kind::Attribute {
                    quote!(text.attribute(__xml_out,#name))
                } else {
                    emit
                };
                let spelling = self
                    .opts
                    .boolean_output()
                    .map(|mode| quote!(let text=text.booleans(#mode);));
                quote!(#x::__private::write_list(items,#sep,limits.groups,|text|{#spelling #emit})?;)
            } else {
                let bin = seq.binary(x);
                quote!(let text=#bin.encode(items);let text=text.as_str();#emit?;)
            }
        };
        let body = quote! {
            let limits=#bounds;
            if !limits.accepts(items.len()){return Err(#x::EncodeError::InvalidValue);}
            #write
        };
        if self.count == Count::Optional {
            quote!(if let Some(items)=#var{#body})
        } else {
            quote!({let items=#var;#body})
        }
    }
}
