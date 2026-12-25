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

fn validate_mapping(field: &syn::Field, opts: &Options, count: Count) -> Result<()> {
    if opts.skip_read && opts.skip_write && matches!(opts.kind, Kind::Element | Kind::Flatten) {
        return Err(syn::Error::new_spanned(
            field,
            "skip requires an explicit field mapping, remove element or flatten and specify the excluded name",
        ));
    }
    if opts.kind == Kind::Flatten
        && (count != Count::One
            || opts.skip_if.is_some()
            || (opts.default.is_some() && !opts.skip_read))
    {
        return Err(syn::Error::new_spanned(
            field,
            "flatten requires one named record without skip_if or an input default",
        ));
    }
    if matches!(opts.kind, Kind::Text | Kind::Element | Kind::Flatten) && opts.has_name() {
        return Err(syn::Error::new_spanned(
            field,
            "this field does not supply an XML name",
        ));
    }
    Ok(())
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
        if opts.other.is_some() {
            return Err(syn::Error::new_spanned(
                field,
                "other requires an enum variant",
            ));
        }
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
        if opts.has_boolean() {
            let boolean = matches!(&item, Type::Path(p) if p.path.segments.last().is_some_and(|s|s.ident=="bool"));
            if !boolean
                || opts.with.is_some()
                || matches!(opts.sequence.format, Format::Base64 | Format::Hex)
                || matches!(opts.kind, Kind::Element | Kind::Flatten)
                || opts.kind == Kind::Wrapped && opts.sequence.item.is_none()
                || opts.skip_read && opts.skip_write
            {
                return Err(syn::Error::new_spanned(
                    field,
                    "boolean requires bool scalar items without another codec",
                ));
            }
        }
        if (opts.with.is_some() || opts.cdata.is_some())
            && (collection
                || !matches!(opts.kind, Kind::Text | Kind::Child | Kind::Attribute)
                || opts.kind == Kind::Attribute && opts.cdata.is_some())
        {
            return Err(syn::Error::new_spanned(
                field,
                "with requires a scalar, cdata requires text or a scalar child",
            ));
        }
        validate_mapping(field, &opts, count)?;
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
    fn read_attribute(&self, x: &Tokens, var: &Ident, name: &Tokens, detach: &Tokens) -> Tokens {
        let ty = &self.item;
        let read = if let Some(mode) = self.opts.boolean_input() {
            quote!(__xml_in.attribute::<#x::__private::Cow<'__xml_de,str>>(#name).and_then(|v|#x::Boolean::parse(#mode,&v).map_err(#x::DecodeError::from)))
        } else if let Some(m) = &self.opts.with {
            quote!(__xml_in.attribute::<#x::__private::Cow<'__xml_de,str>>(#name).and_then(|v|#m::decode(v).map_err(#x::DecodeError::from)))
        } else {
            quote!(__xml_in.attribute::<#ty>(#name))
        };
        let remap = self
            .opts
            .remap_boolean()
            .then(|| quote!(__xml_in.exclude_attribute(#name);));
        quote! {
            let #var=match #read{
                Ok(v)=>Some(v),
                Err(#x::DecodeError::Missing)=>None,
                Err(err)=>return Err(err),
            };
            #detach #remap
        }
    }

    fn read_list(&self, x: &Tokens, var: &Ident, name: &Tokens, read: &Tokens) -> Tokens {
        let ty = &self.item;
        let kind = self.opts.kind;
        let sep = self.opts.sequence.separator();
        let owner = if matches!(kind, Kind::Attribute | Kind::Text) {
            quote!(__xml_in)
        } else {
            quote!(__xml_child)
        };
        let regenerate = if kind == Kind::Attribute {
            quote!(__xml_in.exclude_attribute(#name);)
        } else {
            quote!(#owner.regenerate_text();)
        };
        if let Some(mode) = self.opts.boolean_input() {
            let remap = self.opts.remap_boolean().then_some(&regenerate);
            quote! {
                let __xml_bool_raw:#x::__private::Cow<'__xml_de,str>=#read?;
                #var.read_booleans(&__xml_bool_raw,#sep,#mode)?;
                #remap
            }
        } else {
            let action = if self.opts.remap_boolean() {
                quote!(#var.read(#read?,#sep,#owner.value_scope())?; #regenerate)
            } else {
                quote!(if #var.read(#read?,#sep,#owner.value_scope())? { #regenerate })
            };
            quote!(#owner.scalar_policy::<#ty>()?; #action)
        }
    }

    fn boolean_text(&self, x: &Tokens, owner: &Tokens) -> Tokens {
        let read = if let Some(mode) = self.opts.boolean_input() {
            quote!(#x::Boolean::parse(#mode, &#owner.text::<#x::__private::Cow<'__xml_de,str>>()?)?)
        } else {
            quote!(#owner.text::<bool>()?)
        };
        let regenerate = self
            .opts
            .remap_boolean()
            .then(|| quote!(#owner.regenerate_text();));
        quote!({let __xml_bool_value=#read; #regenerate __xml_bool_value})
    }

    fn scalar_read(&self, x: &Tokens, read: &Tokens) -> Tokens {
        if let Some(m) = &self.opts.with {
            quote!({let raw:#x::__private::Cow<'__xml_de,str>=#read?; #m::decode(raw)?})
        } else {
            quote!(#read?)
        }
    }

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
        let scalar = self.opts.cdata.is_some()
            || self.opts.sequence.format == Format::List
            || matches!(self.opts.kind, Kind::Attribute | Kind::Text);
        let named = self.opts.sequence.item.is_none()
            && matches!(self.opts.kind, Kind::Element | Kind::Wrapped);
        if !self.opts.skip_write && self.opts.with.is_none() {
            let pred = if self.opts.kind == Kind::Flatten {
                parse_quote!(#ty:#x::__private::FlatEncode)
            } else if scalar {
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
        if !self.opts.skip_read && self.opts.with.is_none() {
            let pred = if self.opts.kind == Kind::Flatten {
                parse_quote!(#ty:#x::__private::FlatDecode<'__xml_de>)
            } else if scalar {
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

    /// Replay can use source spelling only when this field owns both directions.
    fn detach(&self, x: &Tokens) -> Tokens {
        let input = self.opts.name(x, &self.id, true);
        let action = match self.opts.kind {
            Kind::Attribute => quote!(__xml_in.exclude_attribute(#input);),
            Kind::Text => return Tokens::new(),
            _ => quote!(__xml_child.detach_input();),
        };
        if self.opts.skip_write {
            action
        } else if self.opts.directional() {
            let output = self.opts.name(x, &self.id, false);
            if self.opts.kind == Kind::Attribute {
                quote!(if #input != #output { #action })
            } else {
                quote!(if #input != #output { __xml_child.replace_input(#output); })
            }
        } else {
            Tokens::new()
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
                Kind::Flatten => quote!(#x::__private::FlatEncode::children(__xml_v,__xml_out)?;),
                Kind::Child if self.opts.cdata.is_some() => {
                    quote!(__xml_out.element(#name,&#x::__private::CData(__xml_v))?;)
                }
                Kind::Text if self.opts.cdata.is_some() => quote!(__xml_out.cdata(__xml_v)?;),
                Kind::Child if self.opts.with.is_some() || self.opts.boolean_output().is_some() => {
                    quote!(__xml_out.value(#name,__xml_v)?;)
                }
                Kind::Child => quote!(__xml_out.element(#name,__xml_v)?;),
                Kind::Attribute => quote!(__xml_out.attribute(#name,__xml_v)?;),
                Kind::Text => quote!(__xml_out.text(__xml_v)?;),
                Kind::Element => quote!(__xml_out.child(__xml_v)?;),
                Kind::Wrapped => {
                    quote!(__xml_out.element(#name,&#x::__private::Wrapped(::core::slice::from_ref(__xml_v)))?;)
                }
            };
            let convert = self
                .opts
                .with
                .as_ref()
                .map(|m| quote!(let __xml_v=&#m::encode(__xml_v)?;));
            let boolean = self
                .opts
                .boolean_output()
                .map(|mode| quote!(let __xml_v=#x::Boolean::spelling(#mode,*__xml_v);));
            let call = quote!(#convert #boolean #call);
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

    /// Attributes are available on the containing reader at completion.
    late: Tokens,

    /// Per-field name match ranks.
    ranks: Vec<Tokens>,

    /// Actions indexed by winning rank.
    arms: Vec<Tokens>,

    /// Final field values.
    values: Vec<Tokens>,
}

impl Decode {
    fn exclude(&mut self, x: &Tokens, f: &Field, name: &Tokens) {
        match f.opts.kind {
            Kind::Attribute => self.late.extend(quote!(__xml_in.exclude_attribute(#name);)),
            Kind::Child | Kind::Wrapped => {
                let index = self.arms.len();
                self.ranks
                    .push(quote!(if __xml_name==#name{#x::Match::Exact}else{#x::Match::None}));
                self.arms
                    .push(quote!(Some(#index)=>__xml_child.exclude_child()?,));
            }
            _ => (),
        }
    }

    fn field(&mut self, x: &Tokens, f: &Field, var: &Ident) {
        let ty = &f.item;
        let name = f.opts.name(x, &f.id, true);
        let fallback = f.default();
        if f.opts.skip_read {
            self.exclude(x, f, &name);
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
        let detach = f.detach(x);
        if f.opts.kind == Kind::Flatten {
            let index = self.arms.len();
            let decoder = quote!(<#ty as #x::__private::FlatDecode<'__xml_de>>);
            self.init.extend(quote!(let mut #var=#decoder::decoder();));
            self.ranks.push(quote!(#decoder::rank(__xml_name)));
            self.arms.push(
                quote!(Some(#index)=>{#detach #var(#x::__private::FieldEvent::Child(__xml_child))?;},),
            );
            self.values.push(quote!(#var(#x::__private::FieldEvent::Finish(__xml_in))?.ok_or(#x::DecodeError::Missing)?));
            return;
        }
        if f.collection {
            self.collection(x, f, var, &detach);
            return;
        }
        if f.opts.kind == Kind::Text {
            self.values.push(if f.opts.has_boolean() {
                f.boolean_text(x, &quote!(__xml_in))
            } else {
                f.scalar_read(x, &quote!(__xml_in.text()))
            });
            return;
        }
        if f.opts.kind == Kind::Attribute {
            self.late.extend(f.read_attribute(x, var, &name, &detach));
        } else {
            let index = self.arms.len();
            let rank = if f.opts.kind == Kind::Element {
                quote!(<#ty as #x::XmlElement>::match_name(__xml_name))
            } else {
                quote!(if __xml_name==#name{#x::Match::Exact}else{#x::Match::None})
            };
            self.ranks.push(rank);
            let read = if f.opts.has_boolean() {
                f.boolean_text(x, &quote!(__xml_child))
            } else if f.opts.with.is_some() || f.opts.cdata.is_some() {
                f.scalar_read(x, &quote!(__xml_child.text()))
            } else if f.opts.kind == Kind::Wrapped {
                quote!({
                    let mut item=None;
                    while __xml_child.next_child(|e|{
                        if <#ty as #x::XmlElement>::match_name(e.name())==#x::Match::None{return e.unknown();}
                        if item.is_some(){return Err(#x::DecodeError::Duplicate);}
                        item=Some(e.decode::<#ty>()?);
                        Ok(())
                    })?.is_some(){}
                    item.ok_or(#x::DecodeError::Missing)?
                })
            } else {
                quote!(<#ty as #x::XmlDecode>::xml_decode(__xml_child)?)
            };
            self.init
                .extend(quote!(let mut #var=::core::option::Option::<#ty>::None;));
            self.arms.push(quote!(Some(#index)=>{
                    if #var.is_some(){return Err(#x::DecodeError::Duplicate);}
                    #detach #var=Some(#read);
                },));
        }
        if f.opts.kind != Kind::Attribute {
            self.late.extend(quote!(let #var=#var.take();));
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

/// Codec bodies for one struct or choice variant.
pub(super) struct Arms {
    /// Pattern and serialization body.
    pub encode: Tokens,

    /// Construction expression.
    pub decode: Tokens,

    /// Named records can also share their parent's tag.
    pub flat: Option<Flat>,
}

/// Independent phases of a named record.
pub(super) struct Flat {
    /// Register output field names in the shared scope.
    pub claims: Tokens,

    /// Write attributes while the tag is open.
    pub attributes: Tokens,

    /// Write children in field order.
    pub children: Tokens,

    /// Enumerate attribute claims.
    pub collect: Tokens,

    /// Rank a child without consuming it.
    pub rank: Tokens,

    /// Accumulate interleaved children.
    pub decoder: Tokens,
}

fn attribute_checks(x: &Tokens, fields: &[Field]) -> (Tokens, Tokens) {
    let attributes: Vec<_> = fields
        .iter()
        .filter(|f| f.opts.kind == Kind::Attribute)
        .map(|f| f.opts.name(x, &f.id, true))
        .collect();
    let nested: Vec<_> = fields
        .iter()
        .filter(|f| f.opts.kind == Kind::Flatten && !f.opts.skip_read)
        .map(|f| {
            let ty = &f.ty;
            let claim = quote!(<#ty as #x::__private::FlatDecode<'__xml_de>>::claims(__xml_names,__xml_in)?;);
            if f.opts.skip_write {
                quote!({
                    let start = __xml_names.len();
                    #claim
                    for &name in &__xml_names[start..] { __xml_in.exclude_attribute(name); }
                })
            } else {
                claim
            }
        })
        .collect();
    let collect = quote! {
        #(__xml_names.push(#attributes);)*
        #(#nested)*
    };
    let check = if !nested.is_empty() {
        quote! {
            let __xml_names=&mut #x::__private::Vec::new();
            #collect
            #x::__private::unique(__xml_names)?;
        }
    } else if attributes.len() > 1 {
        quote!(#x::__private::unique(&[#(#attributes),*])?;)
    } else {
        Tokens::new()
    };
    (collect, check)
}

fn output_claims(x: &Tokens, fields: &[Field], bindings: &[Ident]) -> Tokens {
    let mut claims = Tokens::new();
    for (f, var) in fields.iter().zip(bindings) {
        if f.opts.skip_write {
            if f.opts.skip_read
                && matches!(f.opts.kind, Kind::Child | Kind::Wrapped | Kind::Attribute)
            {
                let name = f.opts.name(x, &f.id, true);
                let attr = f.opts.kind == Kind::Attribute;
                claims.extend(quote!(__xml_claims.next_field();__xml_claims.claim(#attr,#name)?;));
            }
            continue;
        }
        match f.opts.kind {
            Kind::Flatten => {
                claims.extend(quote!(#x::__private::FlatEncode::claims(#var,__xml_claims)?;));
            }
            Kind::Text => (),
            Kind::Element => {
                let claim = quote!(__xml_claims.claim(false,#x::XmlElement::element_name(item))?;);
                let ty = &f.item;
                claims.extend(quote!(__xml_claims.next_field();__xml_claims.selector(<#ty as #x::XmlElement>::match_name);));
                claims.extend(match f.count {
                    Count::One => quote!({let item=#var;#claim}),
                    Count::Optional => quote!(if let Some(item)=#var{#claim}),
                    Count::Many => quote!(for item in #var{#claim}),
                });
            }
            _ => {
                let name = f.opts.name(x, &f.id, false);
                let attr = f.opts.kind == Kind::Attribute;
                claims.extend(quote!(__xml_claims.next_field();__xml_claims.claim(#attr,#name)?;));
            }
        }
    }
    claims
}

fn needs_preflight(fields: &[Field]) -> bool {
    // Distinct inferred names in both conventions cannot collide, even if
    // the caller selects the convention through a shared runtime config.
    let mut spellings = std::collections::BTreeSet::new();
    if fields.iter().all(|f| {
        !matches!(f.opts.kind, Kind::Flatten | Kind::Element)
            && !f.opts.has_name()
            && spellings.insert((
                f.opts.kind == Kind::Attribute,
                crate::options::inferred_names(&f.id).1,
            ))
    }) {
        return false;
    }

    fields
        .iter()
        .any(|f| f.opts.kind == Kind::Flatten && !f.opts.skip_write)
        || fields
            .iter()
            .filter(|f| {
                (!f.opts.skip_write || f.opts.skip_read)
                    && !matches!(f.opts.kind, Kind::Text | Kind::Attribute)
            })
            .take(2)
            .count()
            == 2
}

/// Generate matching encode and decode arms for a struct or a single enum variant.
pub(super) fn arms(x: &Tokens, variant: Option<&Ident>, shape: &Fields, fields: &[Field]) -> Arms {
    let ctor = variant.map_or_else(|| quote!(Self), |id| quote!(Self::#id));
    let mut attr = Tokens::new();
    let mut content = Tokens::new();
    let mut decode = Decode::default();
    let mut bindings = Vec::new();
    let ids: Vec<_> = fields.iter().map(|f| &f.id).collect();
    for (i, f) in fields.iter().enumerate() {
        let var = format_ident!("__xml_field_{i}");
        if f.opts.kind == Kind::Flatten && !f.opts.skip_write {
            attr.extend(quote!(#x::__private::FlatEncode::attributes(#var,__xml_out)?;));
        }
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
        late,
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
    let (collect, check) = attribute_checks(x, fields);
    let claims = output_claims(x, fields, &bindings);
    let preflight = needs_preflight(fields).then(|| {
        quote! {
            let __xml_claims=&mut #x::__private::Claims::default();
            #claims
            __xml_claims.validate()?;
        }
    });
    let text = fields
        .iter()
        .any(|f| f.opts.kind == Kind::Text && !(f.opts.skip_read && f.opts.skip_write));
    let dispatch = if ranks.is_empty() {
        quote!(__xml_child.unknown()?;)
    } else {
        quote! {
            let __xml_name=__xml_child.name();
            match #x::Match::select([#(#ranks),*])?{
                #(#arms)*
                _=>__xml_child.unknown()?,
            }
        }
    };
    let encode = quote!(#pat=>{#preflight #attr #content Ok(())});
    if !text && matches!(shape, Fields::Named(_)) && variant.is_none() {
        let flat = Flat {
            claims: quote!(match self{#pat=>{#claims Ok(())}}),
            attributes: quote!(match self{#pat=>{#attr Ok(())}}),
            children: quote!(match self{#pat=>{#content Ok(())}}),
            collect,
            rank: quote!(#x::__private::best(&[#(#ranks),*])),
            decoder: quote! {
                #init
                move |event|match event{
                    #x::__private::FieldEvent::Child(__xml_child)=>{#dispatch Ok(None)}
                    #x::__private::FieldEvent::Finish(__xml_in)=>{#late Ok(Some(#value))}
                }
            },
        };
        let decode = quote!({
            #check
            let mut decoder=<Self as #x::__private::FlatDecode<'__xml_de>>::decoder();
            while __xml_in.next_child(|child|decoder(#x::__private::FieldEvent::Child(child)))?.is_some(){}
            decoder(#x::__private::FieldEvent::Finish(__xml_in))?.ok_or(#x::DecodeError::Missing)
        });
        return Arms {
            encode,
            decode,
            flat: Some(flat),
        };
    }
    let children = (!text).then(|| {
        quote! {
            while __xml_in.next_child(|__xml_child|{#dispatch Ok(())})?.is_some(){}
        }
    });
    Arms {
        encode,
        decode: quote!({#check #init #children #late Ok(#value)}),
        flat: None,
    }
}

impl Decode {
    fn collection(&mut self, x: &Tokens, f: &Field, var: &Ident, detach: &Tokens) {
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
                let consume = f.read_list(x, var, &name, &read);
                (
                    quote!(let mut #var=#x::__private::List::<#ty>::new(#limits);),
                    consume,
                    quote!(#var.finish()?),
                )
            }
            Format::Base64 | Format::Hex => {
                let bin = seq.binary(x);
                (
                    quote!(let mut #var=None;),
                    quote! {
                        if #var.is_some(){return Err(#x::DecodeError::Duplicate);}
                        let raw:#x::__private::Cow<'__xml_de,str>=#read?;
                        #var=Some(#bin.decode(&raw,(#limits).max)?);
                    },
                    quote!(#var.take()),
                )
            }
            Format::Children => {
                let owner = if kind == Kind::Wrapped {
                    quote!(e)
                } else {
                    quote!(__xml_child)
                };
                let item = if f.opts.has_boolean() {
                    f.boolean_text(x, &owner)
                } else {
                    quote!(<#ty as #x::XmlDecode>::xml_decode(#owner)?)
                };
                let consume = if kind == Kind::Wrapped {
                    let matches = if let Some(local) = &seq.item {
                        quote!(e.name()==#x::Name::new((#name).namespace,#local))
                    } else {
                        quote!(<#ty as #x::XmlElement>::match_name(e.name())!=#x::Match::None)
                    };
                    quote! {
                        if #var.is_some(){return Err(#x::DecodeError::Duplicate);}
                        let mut values=#x::__private::Vec::new();
                        while __xml_child.next_child(|e|{
                            if !(#matches){return e.unknown();}
                            if values.len()>=(#limits).max{return Err(#x::DecodeError::Unexpected);}
                            values.push(#item);
                            Ok(())
                        })?.is_some(){}
                        #var=Some(values);
                    }
                } else {
                    quote! {
                        let items=#var.get_or_insert_with(#x::__private::Vec::new);
                        if items.len()>=(#limits).max{return Err(#x::DecodeError::Unexpected);}
                        items.push(#item);
                    }
                };
                (
                    quote!(let mut #var=::core::option::Option::<#x::__private::Vec<#ty>>::None;),
                    consume,
                    quote!(#var.take()),
                )
            }
        };
        self.init.extend(init);
        match kind {
            Kind::Text => self.init.extend(consume),
            Kind::Attribute => self.late.extend(quote! {
                if __xml_in.attributes().iter().any(|attr|attr.tag.name()==#name){#consume #detach}
            }),
            _ => {
                self.ranks.push(if kind == Kind::Element {
                    quote!(<#ty as #x::XmlElement>::match_name(__xml_name))
                } else {
                    quote!(if __xml_name==#name{#x::Match::Exact}else{#x::Match::None})
                });
                self.arms.push(quote!(Some(#index)=>{#detach #consume},));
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
