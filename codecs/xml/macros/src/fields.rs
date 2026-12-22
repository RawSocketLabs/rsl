use crate::collection::Format;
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

    /// Fixed-size array capacity, when present.
    pub array: Option<syn::Expr>,

    /// Whether this field has a collection payload.
    pub collection: bool,

    /// Collection semantics.
    pub count: Count,

    /// Mapping directives.
    pub opts: Options,
}

fn occurrence(ty: &Type) -> (Count, Type) {
    if let Type::Array(a) = ty {
        return (Count::Many, (*a.elem).clone());
    }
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
        let (count, mut item) = occurrence(&field.ty);
        let outer = if count == Count::Optional {
            &item
        } else {
            &field.ty
        };
        let array = if let Type::Array(a) = outer {
            Some(a.len.clone())
        } else {
            None
        };
        let collection = occurrence(outer).0 == Count::Many;
        if collection && count == Count::Optional {
            item = occurrence(&item).1;
        }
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
        opts.sequence
            .validate(&field.ty, opts.kind, collection, count == Count::Optional)?;
        if !collection && count == Count::Optional && opts.kind == Kind::Text {
            return Err(syn::Error::new_spanned(
                field,
                "optional text cannot distinguish absence",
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
            array,
            collection,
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
        } else if self.count == Count::Optional
            || (self.count == Count::Many && self.array.is_none())
            || self.opts.skip_read
        {
            Some(quote!(::core::default::Default::default()))
        } else {
            None
        }
    }

    pub(super) fn needs_default(&self) -> bool {
        (self.count == Count::One || (self.array.is_some() && self.count == Count::Many))
            && (self.opts.implicit_default || (self.opts.skip_read && self.opts.default.is_none()))
    }

    pub(super) fn bounds(&self, x: &Tokens, enc: &mut Generics, dec: &mut Generics) {
        let ty = &self.item;
        let scalar = self.opts.sequence.format == Format::List
            || matches!(self.opts.kind, Kind::Attribute | Kind::Text);
        let named = self.opts.sequence.item.is_none()
            && matches!(self.opts.kind, Kind::Element | Kind::Wrapped);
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
            let ty = &self.ty;
            dec.make_where_clause()
                .predicates
                .push(parse_quote!(#ty: ::core::default::Default));
        }
    }

    fn encode(&self, x: &Tokens, var: &Ident) -> Tokens {
        let check = if self.collection && (self.opts.skip_write || self.opts.skip_if.is_some()) {
            let valid = self.valid(x, &quote!(#var));
            quote!(if !(#valid){return Err(#x::EncodeError::InvalidValue);})
        } else {
            Tokens::new()
        };
        if self.opts.skip_write {
            return check;
        }
        let name = self.opts.name(x, &self.id, false);
        let write = if self.collection {
            self.write_collection(x, var)
        } else {
            let call = match self.opts.kind {
                Kind::Child => quote!(__xml_out.element(#name,__xml_v)?;),
                Kind::Attribute => quote!(__xml_out.attribute(#name,__xml_v)?;),
                Kind::Text => quote!(__xml_out.text(__xml_v)?;),
                Kind::Element => quote!(__xml_out.child(__xml_v)?;),
                Kind::Wrapped => {
                    quote!(__xml_out.element(#name,&#x::__private::Wrapped(::core::slice::from_ref(__xml_v)))?;)
                }
            };
            match self.count {
                Count::One => quote!({let __xml_v=#var;#call}),
                Count::Optional => quote!(if let ::core::option::Option::Some(__xml_v)=#var{#call}),
                Count::Many => unreachable!(),
            }
        };
        if let Some(test) = &self.opts.skip_if {
            quote!(#check if !(#test)(#var){#write})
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
            let default = fallback.expect("skipped fields have defaults");
            if f.collection {
                let full = &f.ty;
                let valid = f.valid(x, &quote!(value));
                self.values.push(quote!({
                    let value:#full=#default;
                    if !(#valid){return Err(#x::DecodeError::Unexpected);}
                    value
                }));
            } else {
                self.values.push(default);
            }
            return;
        }
        if f.collection {
            self.collection(x, f, var);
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
            let read = if f.opts.kind == Kind::Wrapped {
                quote!(__xml_child.child::<#ty>()?)
            } else {
                quote!(<#ty as #x::XmlDecode>::xml_decode(__xml_child)?)
            };
            self.init
                .extend(quote!(let mut #var=::core::option::Option::<#ty>::None;));
            self.arms.push(quote!(Some(#index)=>{
                    if #var.is_some(){return Err(#x::DecodeError::Unexpected);}
                    #var=Some(#read);
                },));
        }
        self.values.push(match f.count {
            Count::Optional if f.opts.default.is_some() => {
                quote!(if #var.is_some(){#var}else{#fallback})
            }
            Count::Many => unreachable!(),
            Count::Optional => quote!(#var),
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

impl Decode {
    fn collection(&mut self, x: &Tokens, f: &Field, var: &Ident) {
        let seq = &f.opts.sequence;
        let ty = &f.item;
        let name = f.opts.name(x, &f.id, true);
        let limits = f.limits(x);
        let kind = f.opts.kind;
        let index = self.arms.len();
        let read = if kind == Kind::Attribute {
            quote!(__xml_in.attribute(#name))
        } else if kind == Kind::Text {
            quote!(__xml_in.text())
        } else {
            quote!(__xml_child.text())
        };
        let (init, consume, finish) = match seq.format {
            Format::List => {
                let sep = seq.separator();
                (
                    quote!(let mut #var=#x::__private::List::<#ty>::new(#limits);),
                    quote!(#var.read(#read?,#sep)?;),
                    quote!(#var.finish()?),
                )
            }
            Format::Base64 | Format::Hex => {
                let bin = seq.binary(x);
                (
                    quote!(let mut #var=None;),
                    quote! {
                        if #var.is_some(){return Err(#x::DecodeError::Unexpected);}
                        let raw:#x::__private::Cow<'__xml_de,str>=#read?;
                        #var=Some(#bin.decode(&raw,(#limits).max)?);
                    },
                    quote!(#var),
                )
            }
            Format::Children => {
                let consume = if kind == Kind::Wrapped {
                    let next = if let Some(local) = &seq.item {
                        quote! {
                            if e.name()!=#x::Name::new((#name).namespace,#local){return Err(#x::DecodeError::Unexpected);}
                            <#ty as #x::XmlDecode>::xml_decode(e)
                        }
                    } else {
                        quote!(e.decode::<#ty>())
                    };
                    quote! {
                        if #var.is_some(){return Err(#x::DecodeError::Unexpected);}
                        let mut values=#x::__private::Vec::new();
                        while let Some(item)=__xml_child.next_child(|e|{
                            if values.len()>=(#limits).max{return Err(#x::DecodeError::Unexpected);}
                            #next
                        })?{values.push(item);}
                        #var=Some(values);
                    }
                } else {
                    quote! {
                        let items=#var.get_or_insert_with(#x::__private::Vec::new);
                        if items.len()>=(#limits).max{return Err(#x::DecodeError::Unexpected);}
                        items.push(<#ty as #x::XmlDecode>::xml_decode(__xml_child)?);
                    }
                };
                (
                    quote!(let mut #var=::core::option::Option::<#x::__private::Vec<#ty>>::None;),
                    consume,
                    quote!(#var),
                )
            }
        };
        self.init.extend(init);
        match kind {
            Kind::Text => self.init.extend(consume),
            Kind::Attribute => self.init.extend(quote! {
                if __xml_in.attributes().iter().any(|attr|attr.tag.name()==#name){#consume}
            }),
            _ => {
                self.ranks.push(if kind == Kind::Element {
                    quote!(<#ty as #x::XmlElement>::match_name(__xml_child.name()))
                } else {
                    quote!(if __xml_child.name()==#name{#x::Match::Exact}else{#x::Match::None})
                });
                self.arms.push(quote!(Some(#index)=>{#consume},));
            }
        }
        self.finish_collection(x, f, &finish);
    }

    fn finish_collection(&mut self, x: &Tokens, f: &Field, finish: &Tokens) {
        let convert = if f.array.is_some() {
            quote!(items.try_into().map_err(|_|#x::DecodeError::Unexpected)?)
        } else {
            quote!(items)
        };
        let present = if f.count == Count::Optional {
            quote!(Some(#convert))
        } else {
            convert
        };
        let absent = f.default().unwrap_or_else(||{
            let ty=&f.item;
            quote!(#x::__private::Vec::<#ty>::new().try_into().map_err(|_|#x::DecodeError::Missing)?)
        });
        let valid = f.valid(x, &quote!(value));
        let full = &f.ty;
        self.values.push(quote!({
            let value:#full=match #finish{Some(items)=>#present,None=>#absent};
            if !(#valid){return Err(#x::DecodeError::Unexpected);}
            value
        }));
    }
}
