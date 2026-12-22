use crate::options::{Kind, Options};
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::{Fields, GenericArgument, Generics, Ident, PathArguments, Result, Type, parse_quote};

/// Number of field occurrences.
#[derive(PartialEq, Eq, Clone, Copy)]
pub(super) enum Count {
    /// Required singleton.
    One,

    /// Absent or present.
    Optional,

    /// Repeated siblings.
    Many,
}

/// Parsed field and its element type.
pub(super) struct Field {
    /// Rust field identifier.
    pub id: Ident,

    /// Full Rust field type.
    pub ty: Type,

    /// Type for a single occurrence.
    item: Type,

    /// Collection semantics.
    pub count: Count,

    /// Mapping directives.
    pub opts: Options,
}

fn occurrence(ty: &Type) -> (Count, Type) {
    let single = || (Count::One, ty.clone());
    let Type::Path(p) = ty else { return single() };
    let Some(seg) = p.path.segments.last() else {
        return single();
    };
    let PathArguments::AngleBracketed(args) = &seg.arguments else {
        return single();
    };
    let Some(GenericArgument::Type(item)) = args.args.first() else {
        return single();
    };
    if seg.ident == "Option" {
        return (Count::Optional, item.clone());
    }
    if seg.ident == "Vec" {
        return (Count::Many, item.clone());
    }
    (Count::One, ty.clone())
}

pub(super) fn parse(fields: &mut Fields) -> Result<Vec<Field>> {
    let mut result = Vec::new();
    let tuple = matches!(fields, Fields::Unnamed(_));
    if tuple && fields.len() != 1 {
        return Err(syn::Error::new_spanned(
            fields,
            "XML newtypes require exactly one field",
        ));
    }
    let mut content = false;
    let mut text = false;
    for field in fields {
        let mut opts = Options::take(&mut field.attrs)?;
        let (count, item) = occurrence(&field.ty);
        if tuple {
            if opts.kind != Kind::Child {
                return Err(syn::Error::new_spanned(
                    field,
                    "newtypes encode scalar text",
                ));
            }
            opts.kind = Kind::Text;
        }
        if matches!(opts.kind, Kind::Text | Kind::Element) && opts.has_name() {
            return Err(syn::Error::new_spanned(
                field,
                "this field does not supply an XML name",
            ));
        }
        if (count == Count::Many && opts.kind == Kind::Attribute)
            || (count != Count::One && opts.kind == Kind::Text)
        {
            return Err(syn::Error::new_spanned(
                field,
                "unsupported collection mapping",
            ));
        }
        if opts.kind != Kind::Attribute && !(opts.skip_read && opts.skip_write) {
            if text || content && opts.kind == Kind::Text {
                return Err(syn::Error::new_spanned(
                    field,
                    "text cannot be combined with other content",
                ));
            }
            text = opts.kind == Kind::Text;
            content = true;
        }
        result.push(Field {
            id: field
                .ident
                .clone()
                .unwrap_or_else(|| format_ident!("value")),
            ty: field.ty.clone(),
            item,
            count,
            opts,
        });
    }
    Ok(result)
}

impl Field {
    pub(super) fn default(&self) -> Option<Tokens> {
        if let Some(expr) = &self.opts.default {
            Some(quote!(#expr))
        } else if self.count != Count::One || self.opts.skip_read {
            Some(quote!(::core::default::Default::default()))
        } else {
            None
        }
    }

    pub(super) fn needs_default(&self) -> bool {
        self.count == Count::One
            && (self.opts.implicit_default || (self.opts.skip_read && self.opts.default.is_none()))
    }

    pub(super) fn bounds(&self, x: &Tokens, enc: &mut Generics, dec: &mut Generics) {
        let ty = &self.item;
        let scalar = matches!(self.opts.kind, Kind::Attribute | Kind::Text);
        let named = matches!(self.opts.kind, Kind::Element | Kind::Wrapped);
        if !self.opts.skip_write {
            let pred = if scalar {
                parse_quote!(#ty:#x::XmlEncodeValue)
            } else {
                parse_quote!(#ty:#x::XmlEncode)
            };
            enc.make_where_clause().predicates.push(pred);
            if named {
                enc.make_where_clause()
                    .predicates
                    .push(parse_quote!(#ty:#x::XmlElement));
            }
        }
        if !self.opts.skip_read {
            let pred = if scalar {
                parse_quote!(#ty:#x::XmlDecodeValue<'__xml_de>)
            } else {
                parse_quote!(#ty:#x::XmlDecode<'__xml_de>)
            };
            dec.make_where_clause().predicates.push(pred);
            if named {
                dec.make_where_clause()
                    .predicates
                    .push(parse_quote!(#ty:#x::XmlElement));
            }
        }
        if self.needs_default() {
            dec.make_where_clause()
                .predicates
                .push(parse_quote!(#ty: ::core::default::Default));
        }
    }

    fn encode(&self, x: &Tokens, var: &Ident) -> Tokens {
        if self.opts.skip_write {
            return Tokens::new();
        }
        let name = self.opts.name(x, &self.id, false);
        let call = match self.opts.kind {
            Kind::Child => quote!(__xml_out.element(#name,__xml_v)?;),
            Kind::Attribute => quote!(__xml_out.attribute(#name,__xml_v)?;),
            Kind::Text => quote!(__xml_out.text(__xml_v)?;),
            Kind::Element => quote!(__xml_out.child(__xml_v)?;),
            Kind::Wrapped => {
                quote!(__xml_out.element(#name,&#x::__private::Wrapped(::core::slice::from_ref(__xml_v)))?;)
            }
        };
        let write = match self.count {
            Count::One => quote!({let __xml_v=#var;#call}),
            Count::Optional => quote!(if let ::core::option::Option::Some(__xml_v)=#var{#call}),
            Count::Many if self.opts.kind == Kind::Wrapped => {
                quote!(__xml_out.element(#name,&#x::__private::Wrapped(#var))?;)
            }
            Count::Many => quote!(for __xml_v in #var{#call}),
        };
        if let Some(test) = &self.opts.skip_if {
            quote!(if !(#test)(#var){#write})
        } else {
            write
        }
    }
}

/// Generated initialization, dispatch and construction expressions for one content model.
#[derive(Default)]
struct Decode {
    /// Locals available before reading child elements.
    init: Tokens,

    /// Per-field name match ranks.
    ranks: Vec<Tokens>,

    /// Actions indexed by winning rank.
    arms: Vec<Tokens>,

    /// Final field values.
    values: Vec<Tokens>,
}

impl Decode {
    fn field(&mut self, x: &Tokens, f: &Field, var: &Ident) {
        let ty = &f.item;
        let name = f.opts.name(x, &f.id, true);
        let fallback = f.default();
        if f.opts.skip_read {
            self.values
                .push(fallback.expect("skipped fields have defaults"));
            return;
        }
        if f.opts.kind == Kind::Text {
            self.values.push(quote!(__xml_in.text::<#ty>()?));
            return;
        }
        if f.opts.kind == Kind::Attribute {
            self.init.extend(quote! {
                let #var=match __xml_in.attribute::<#ty>(#name){
                    Ok(v)=>Some(v),
                    Err(#x::DecodeError::Missing)=>None,
                    Err(err)=>return Err(err),
                };
            });
        } else {
            let index = self.arms.len();
            let rank = if f.opts.kind == Kind::Element {
                quote!(<#ty as #x::XmlElement>::match_name(__xml_child.name()))
            } else {
                quote!(if __xml_child.name()==#name{#x::Match::Exact}else{#x::Match::None})
            };
            self.ranks.push(rank);
            if f.opts.kind == Kind::Wrapped && f.count == Count::Many {
                self.init.extend(
                    quote!(let mut #var=::core::option::Option::<#x::__private::Vec<#ty>>::None;),
                );
                self.arms.push(quote!(Some(#index)=>{
                    if #var.is_some(){return Err(#x::DecodeError::Unexpected);}
                    let mut items=#x::__private::Vec::new();
                    while let Some(item)=__xml_child.next_child(|item|item.decode::<#ty>())?{
                        items.push(item);
                    }
                    #var=Some(items);
                },));
                self.values
                    .push(quote!(match #var{Some(v)=>v,None=>#fallback}));
                return;
            }
            let read = if f.opts.kind == Kind::Wrapped {
                quote!(__xml_child.child::<#ty>()?)
            } else {
                quote!(<#ty as #x::XmlDecode>::xml_decode(__xml_child)?)
            };
            if f.count == Count::Many {
                self.init
                    .extend(quote!(let mut #var=#x::__private::Vec::<#ty>::new();));
                self.arms.push(quote!(Some(#index)=>#var.push(#read),));
            } else {
                self.init
                    .extend(quote!(let mut #var=::core::option::Option::<#ty>::None;));
                self.arms.push(quote!(Some(#index)=>{
                    if #var.is_some(){return Err(#x::DecodeError::Unexpected);}
                    #var=Some(#read);
                },));
            }
        }
        self.values.push(match f.count {
            Count::Optional if f.opts.default.is_some() => {
                quote!(if #var.is_some(){#var}else{#fallback})
            }
            Count::Many if f.opts.default.is_some() => {
                quote!(if #var.is_empty(){#fallback}else{#var})
            }
            Count::Optional | Count::Many => quote!(#var),
            Count::One => {
                if let Some(d) = fallback {
                    quote!(match #var{Some(v)=>v,None=>#d})
                } else {
                    quote!(#var.ok_or(#x::DecodeError::Missing)?)
                }
            }
        });
    }
}

/// Generate matching encode and decode arms for a struct or a single enum variant.
pub(super) fn arms(
    x: &Tokens,
    ctor: &Tokens,
    shape: &Fields,
    fields: &[Field],
) -> (Tokens, Tokens) {
    let mut attr = Tokens::new();
    let mut content = Tokens::new();
    let mut decode = Decode::default();
    let mut bindings = Vec::new();
    let ids: Vec<_> = fields.iter().map(|f| &f.id).collect();
    for (i, f) in fields.iter().enumerate() {
        let var = format_ident!("__xml_field_{i}");
        let target = if f.opts.kind == Kind::Attribute {
            &mut attr
        } else {
            &mut content
        };
        target.extend(f.encode(x, &var));
        decode.field(x, f, &var);
        bindings.push(var);
    }
    let Decode {
        init,
        ranks,
        arms,
        values,
    } = decode;
    let build = |args: &[Tokens]| match shape {
        Fields::Unit => quote!(#ctor),
        Fields::Unnamed(_) => quote!(#ctor(#(#args),*)),
        Fields::Named(_) => quote!(#ctor{#(#ids:#args),*}),
    };
    let pat = build(&bindings.iter().map(|v| quote!(#v)).collect::<Vec<_>>());
    let value = build(&values);
    let attributes: Vec<_> = fields
        .iter()
        .filter(|f| f.opts.kind == Kind::Attribute && !f.opts.skip_read)
        .map(|f| f.opts.name(x, &f.id, true))
        .collect();
    let check = (attributes.len() > 1).then(|| {
        quote! {
            let __xml_attrs=[#(#attributes),*];
            for (i,attr) in __xml_attrs.iter().enumerate(){
                if __xml_attrs[..i].contains(attr){return Err(#x::DecodeError::Ambiguous);}
            }
        }
    });
    let children = if fields
        .iter()
        .any(|f| f.opts.kind == Kind::Text && !f.opts.skip_read)
    {
        Tokens::new()
    } else if ranks.is_empty() {
        quote!(while __xml_in.next_child(|child| child.skip())?.is_some() {})
    } else {
        quote! {
            while __xml_in.next_child(|__xml_child|{
                match #x::Match::select([#(#ranks),*])?{
                    #(#arms)*
                    _=>__xml_child.skip()?,
                }
                Ok(())
            })?.is_some(){}
        }
    };
    (
        quote!(#pat=>{#attr #content Ok(())}),
        quote!({#check #init #children Ok(#value)}),
    )
}
