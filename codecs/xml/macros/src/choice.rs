//! Enum dispatch shares field codecs across element and attribute choices.
use crate::{
    fields,
    options::{Container, Kind, Options},
};
use proc_macro2::TokenStream as Tokens;
use quote::quote;
use syn::{DataEnum, DeriveInput, Error, Fields, Generics, Result};

/// Element operations plus optional scalar implementations.
#[derive(Default)]
pub(super) struct Choice {
    /// Standalone identity for element choices.
    pub identity: Tokens,

    /// Element dispatch rank.
    pub rank: Tokens,

    /// Selected content decoder.
    pub decode: Tokens,

    /// Content encoder arms.
    pub write: Vec<Tokens>,

    /// Scalar mappings for text enums.
    pub scalar: Scalar,
}

/// Token mappings used by text and attribute discriminators.
#[derive(Default)]
pub(super) struct Scalar {
    /// Select the output spelling.
    labels: Vec<Tokens>,

    /// Decode a matched text value.
    reads: Vec<Tokens>,

    /// Unrecognized scalar mapping.
    fallback: Option<Tokens>,
}

impl Scalar {
    pub(super) fn implement(
        &self,
        input: &DeriveInput,
        opts: &Container,
        x: &Tokens,
        enc: &Generics,
        dec: &Generics,
    ) -> Tokens {
        let name = &input.ident;
        let (_, tg, _) = input.generics.split_for_impl();
        let (eg, _, ew) = enc.split_for_impl();
        let (dg, _, dw) = dec.split_for_impl();
        let cfg = opts.config(x);
        let labels = &self.labels;
        let reads = &self.reads;
        let fallback = self
            .fallback
            .clone()
            .unwrap_or_else(|| quote!(Err(#x::ValueError::Invalid)));
        let mut result = Tokens::new();
        if !opts.read_only {
            result.extend(quote!{
                impl #eg #x::XmlEncodeValue for #name #tg #ew{
                    fn encode_value(&self,out:&mut #x::ValueWriter<'_>)->::core::result::Result<(),#x::EncodeError>{
                        let __xml_config:#x::Config=#cfg;
                        out.push_str(match self{#(#labels),*});
                        Ok(())
                    }
                }
            });
        }
        if !opts.write_only {
            result.extend(quote!{
                impl #dg #x::XmlDecodeValue<'__xml_de> for #name #tg #dw{
                    fn value_config()->#x::Config{#cfg}
                    fn decode_value(value:#x::__private::Cow<'__xml_de,str>)->::core::result::Result<Self,#x::ValueError>{
                        let __xml_config:#x::Config=#cfg;
                        let mut found=None;
                        #(#reads)*
                        if let Some(v)=found {Ok(v)}else{#fallback}
                    }
                }
            });
        }
        result
    }
}

fn validate(v: &syn::Variant, o: &Options, opts: &Container) -> Result<()> {
    if o.with.is_some()
        || o.cdata.is_some()
        || o.sequence.active()
        || o.kind != Kind::Child
        || o.skip_read
        || o.skip_write
        || o.default.is_some()
        || o.skip_if.is_some()
        || (o.other.is_some() && o.has_name())
        || ((opts.kind != Kind::Child) && o.has_namespace())
    {
        return Err(Error::new_spanned(v, "invalid XML variant options"));
    }
    if o.other.is_some() {
        if !matches!(v.fields, Fields::Unit)
            && !matches!(&v.fields,Fields::Unnamed(f) if f.unnamed.len()==1)
        {
            return Err(Error::new_spanned(
                v,
                "other requires a unit or single payload",
            ));
        }
    } else if opts.kind == Kind::Text && !matches!(v.fields, Fields::Unit) {
        return Err(Error::new_spanned(v, "text enums require unit variants"));
    }
    Ok(())
}

pub(super) fn generate(
    e: &mut DataEnum,
    opts: &Container,
    x: &Tokens,
    enc: &mut Generics,
    dec: &mut Generics,
) -> Result<Choice> {
    if e.variants.is_empty() || (opts.kind == Kind::Child && opts.naming.name.is_some()) {
        return Err(Error::new_spanned(
            &e.variants,
            "expected variants and no root rename for element choices",
        ));
    }
    let mut result = Choice::default();
    let mut names = Vec::new();
    let mut identities = Vec::new();
    let mut reads = Vec::new();
    let mut fallback = quote!(Err(#x::DecodeError::Unexpected));
    let mut miss = quote!(#x::Match::None);
    let mut other = false;
    let mut other_label = None;
    for v in &mut e.variants {
        let o = Options::take(&mut v.attrs)?;
        validate(v, &o, opts)?;
        let id = &v.ident;
        let input = o.name(x, id, true);
        let output = o.name(x, id, false);
        let pattern = match v.fields {
            Fields::Unit => quote!(Self::#id),
            Fields::Named(_) => quote!(Self::#id{..}),
            Fields::Unnamed(_) if o.other.is_some() => quote!(Self::#id(payload)),
            Fields::Unnamed(_) => quote!(Self::#id(..)),
        };
        if o.other.is_some() {
            if other {
                return Err(Error::new_spanned(id, "duplicate XML fallback"));
            }
            other = true;
            miss = quote!(#x::Match::Fallback);
            let unit = matches!(v.fields, Fields::Unit);
            if opts.kind != Kind::Child {
                let (label, ctor) = if unit {
                    (quote!((#output).local), quote!(Self::#id))
                } else {
                    (
                        quote!(payload.as_str()),
                        quote!(Self::#id(value.into_owned())),
                    )
                };
                other_label = Some((pattern.clone(), label));
                result.scalar.fallback = Some(quote!(Ok(#ctor)));
                fallback = quote!({__xml_in.unknown_variant()?; Ok(#ctor)});
                result.write.push(if unit {
                    quote!(#pattern=>Ok(()))
                } else {
                    quote!(Self::#id(_)=>Ok(()))
                });
            } else if unit {
                identities.push(quote!(#pattern=>#output));
                result.write.push(quote!(#pattern=>Ok(())));
                fallback = quote!({__xml_in.discard_variant()?;Ok(Self::#id)});
            } else {
                identities.push(quote!(#pattern=>#x::RawElement::name(payload)));
                result
                    .write
                    .push(quote!(#pattern=>{if <Self as #x::XmlElement>::match_name(payload.name())==#x::Match::Exact{return Err(#x::EncodeError::InvalidValue);} #x::XmlEncode::xml_encode(payload,__xml_out)}));
                fallback = quote!(Ok(Self::#id(__xml_in.raw_element()?)));
            }
            continue;
        }
        result.scalar.labels.push(quote!(#pattern=>(#output).local));
        if opts.kind == Kind::Text {
            names.push(input.clone());
            result.scalar.reads.push(quote!{
                if value.as_ref()==(#input).local && found.replace(Self::#id).is_some(){return Err(#x::ValueError::Invalid);}
            });
            continue;
        }
        let fields = fields::parse(&mut v.fields)?;
        for f in &fields {
            f.bounds(x, enc, dec);
        }
        let arms = fields::arms(x, Some(id), &v.fields, &fields);
        let idx = names.len();
        let read = arms.decode;
        reads.push(quote!(Some(#idx)=>#read));
        result.write.push(arms.encode);
        identities.push(quote!(#pattern=>#output));
        names.push(input);
    }
    if let Some((pattern, label)) = other_label {
        result.scalar.labels.push(quote!(#pattern=>{
            let label:&str=#label;
            if false #(|| label==(#names).local)* {return Err(#x::EncodeError::InvalidValue);}
            label
        }));
    }
    result.identity = quote!(match self{#(#identities),*});
    result.rank = quote!(if [#(#names),*].contains(&__xml_name){#x::Match::Exact}else{#miss});
    finish(&mut result, opts, x, &names, &reads, &fallback);
    Ok(result)
}

fn finish(
    result: &mut Choice,
    opts: &Container,
    x: &Tokens,
    names: &[Tokens],
    reads: &[Tokens],
    fallback: &Tokens,
) {
    if opts.kind == Kind::Text {
        result.write = vec![quote!(_=>__xml_out.text(self))];
        result.decode = quote!(__xml_in.text());
    } else if let Some(tag) = &opts.tag {
        let labels = &result.scalar.labels;
        let arms = &result.write;
        result.write = vec![quote!(_=>{
            let label:&str=match self{#(#labels),*};
            __xml_out.attribute(#tag,label)?;
            match self{#(#arms),*}
        })];
        result.decode = quote!({
            let value:#x::__private::Cow<'__xml_de,str>=__xml_in.discriminator(#tag)?;
            match #x::Match::select([#(if value.as_ref()==(#names).local{#x::Match::Exact}else{#x::Match::None}),*])?{#(#reads,)* _=>#fallback}
        });
    } else {
        result.decode = quote!(match #x::Match::select([#(if __xml_in.name()==#names{#x::Match::Exact}else{#x::Match::None}),*])?{#(#reads,)* _=>#fallback});
    }
}
