//! Generates XML codecs for protocol data types.
#![forbid(unsafe_code)]
mod builder;
mod collection;
mod fields;
mod options;

use options::{Container, Kind, Options};
use proc_macro::TokenStream;
use proc_macro_crate::{FoundCrate, crate_name};
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Fields, Result, ext::IdentExt, parse::Parser, parse_quote};

/// Generate XML element identity, content codecs and a named-field builder.
/// Use `read_only`, `write_only` or `no_builder` to omit generated operations.
#[proc_macro_attribute]
pub fn xml(args: TokenStream, item: TokenStream) -> TokenStream {
    expand(args.into(), item.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn expand(args: Tokens, item: Tokens) -> Result<Tokens> {
    let mut opts = Container::default();
    syn::meta::parser(|m| opts.parse(&m)).parse2(args)?;
    let mut input: DeriveInput = syn::parse2(item)?;
    let x = runtime();
    let name = &input.ident;
    let mut enc = input.generics.clone();
    let mut dec = input.generics.clone();
    dec.params.insert(0, parse_quote!('__xml_de));
    let config = opts.config(&x);
    let cfg = quote!(let __xml_config:#x::Config=#config;);
    let mut build = Tokens::new();
    let mut write = Vec::new();
    let mut flat = None;
    let (identity, rank, decode) = match &mut input.data {
        Data::Struct(s) => {
            let fields = fields::parse(&mut s.fields)?;
            for f in &fields {
                f.bounds(&x, &mut enc, &mut dec);
            }
            let arms = fields::arms(&x, None, &s.fields, &fields);
            flat = arms.flat;
            let read = arms.decode;
            write.push(arms.encode);
            if matches!(s.fields, Fields::Named(_)) && !opts.no_builder {
                build = builder::generate(&input, &fields, &x)?;
            }
            let original = name.unraw().to_string();
            let local = opts
                .naming
                .name
                .as_ref()
                .map_or_else(|| quote!(#original), |expr| quote!(#expr));
            let root = quote!(#x::Name::new(__xml_config.ns,#local));
            (
                root.clone(),
                quote!(if __xml_name==#root{#x::Match::Exact}else{#x::Match::None}),
                read,
            )
        }
        Data::Enum(e) => {
            if e.variants.is_empty() || opts.naming.name.is_some() {
                return Err(syn::Error::new_spanned(
                    name,
                    "XML choices require named variants and no root name",
                ));
            }
            choice(e, &x, &mut enc, &mut dec, &mut write)?
        }
        Data::Union(_) => return Err(syn::Error::new_spanned(name, "XML does not support unions")),
    };
    let (ig, tg, wc) = input.generics.split_for_impl();
    let (eg, _, ew) = enc.split_for_impl();
    let (dg, _, dw) = dec.split_for_impl();
    let check = choice_check(&input, &x);
    let vis = &input.vis;
    let mut output = quote! {
        #input
        #build
        impl #ig #x::XmlElement for #name #tg #wc{
            fn element_name(&self)->#x::Name<'_>{#cfg #identity}
            fn match_name(__xml_name:#x::Name<'_>)->#x::Match{#cfg #rank}
        }
    };
    if !opts.read_only {
        output.extend(quote!{
        impl #eg #x::XmlEncode for #name #tg #ew{
            fn xml_encode(&self,__xml_out:&mut #x::ElementWriter<'_>)->::core::result::Result<(),#x::EncodeError>{
                #cfg #check match self{#(#write),*}
            }
        }
        impl #eg #name #tg #ew{
            #[doc="Encode a UTF-8 document.\n\n# Errors\nPropagates XML encoding failures."]
            #vis fn to_bytes(&self)->::core::result::Result<#x::__private::Vec<u8>,#x::EncodeError>{#x::to_vec(self)}
            #[doc="Encode an XML string.\n\n# Errors\nPropagates XML encoding failures."]
            #vis fn to_xml(&self)->::core::result::Result<#x::__private::String,#x::EncodeError>{#x::XmlEncode::to_xml(self)}
        }
    });
    }
    if !opts.write_only {
        let methods = decode_methods(vis, &x);
        output.extend(quote!{
        impl #dg #x::XmlDecode<'__xml_de> for #name #tg #dw{
            fn xml_decode(__xml_in:&mut #x::ElementReader<'__xml_de,'_>)->::core::result::Result<Self,#x::DecodeError>{
                #cfg __xml_in.configure(__xml_config)?; #decode
            }
        }
        impl #ig #name #tg #wc{
            #methods
        }
    });
    }
    if let Some(flat) = flat {
        output.extend(flat.implement(&x, &input, &enc, &dec, &opts));
    }
    Ok(output)
}

fn choice(
    e: &mut syn::DataEnum,
    x: &Tokens,
    enc: &mut syn::Generics,
    dec: &mut syn::Generics,
    write: &mut Vec<Tokens>,
) -> Result<(Tokens, Tokens, Tokens)> {
    let mut names = Vec::new();
    let mut identities = Vec::new();
    let mut reads = Vec::new();
    for (idx, v) in e.variants.iter_mut().enumerate() {
        let variant = Options::take(&mut v.attrs)?;
        let id = &v.ident;
        if variant.sequence.active()
            || variant.kind != Kind::Child
            || variant.skip_read
            || variant.skip_write
            || variant.default.is_some()
            || variant.skip_if.is_some()
        {
            return Err(syn::Error::new_spanned(
                id,
                "expected variant name or namespace",
            ));
        }
        let fields = fields::parse(&mut v.fields)?;
        for f in &fields {
            f.bounds(x, enc, dec);
        }
        let fields::Arms {
            encode: arm,
            decode: read,
            ..
        } = fields::arms(x, Some(id), &v.fields, &fields);
        let ident = variant.name(x, id, false);
        let pattern = match v.fields {
            Fields::Unit => quote!(Self::#id),
            Fields::Named(_) => quote!(Self::#id{..}),
            Fields::Unnamed(_) => quote!(Self::#id(..)),
        };
        identities.push(quote!(#pattern=>#ident));
        names.push(variant.name(x, id, true));
        write.push(arm);
        reads.push(quote!(Some(#idx)=>#read));
    }
    Ok((
        quote!(match self{#(#identities),*}),
        quote!(if [#(#names),*].contains(&__xml_name){#x::Match::Exact}else{#x::Match::None}),
        quote!(match #x::Match::select([#(if __xml_in.name()==#names{#x::Match::Exact}else{#x::Match::None}),*])?{#(#reads,)* _=>Err(#x::DecodeError::Unexpected)}),
    ))
}

impl fields::Flat {
    fn implement(
        &self,
        x: &Tokens,
        input: &DeriveInput,
        enc: &syn::Generics,
        dec: &syn::Generics,
        opts: &Container,
    ) -> Tokens {
        let name = &input.ident;
        let (_, tg, _) = input.generics.split_for_impl();
        let (eg, _, ew) = enc.split_for_impl();
        let (dg, _, dw) = dec.split_for_impl();
        let config = opts.config(x);
        let cfg = quote!(let __xml_config:#x::Config=#config;);
        let Self {
            claims,
            attributes,
            children,
            rank,
            collect,
            decoder,
        } = self;
        let mut output = Tokens::new();
        if !opts.read_only {
            output.extend(quote!{
                impl #eg #x::__private::FlatEncode for #name #tg #ew {
                    fn claims<'__xml_borrow>(&'__xml_borrow self,__xml_claims:&mut #x::__private::Claims<'__xml_borrow>)->::core::result::Result<(),#x::EncodeError>{
                        #cfg #claims
                    }
                    fn attributes(&self,__xml_out:&mut #x::ElementWriter<'_>)->::core::result::Result<(),#x::EncodeError>{
                        #cfg #attributes
                    }
                    fn children(&self,__xml_out:&mut #x::ElementWriter<'_>)->::core::result::Result<(),#x::EncodeError>{
                        #cfg #children
                    }
                }
            });
        }
        if !opts.write_only {
            output.extend(quote!{
                impl #dg #x::__private::FlatDecode<'__xml_de> for #name #tg #dw{
                    fn claims(__xml_names:&mut #x::__private::Vec<#x::Name<'static>>,__xml_in:&mut #x::ElementReader<'__xml_de,'_>)->::core::result::Result<(),#x::DecodeError>{
                        #cfg __xml_in.flatten_policy(__xml_config)?;
                        #collect
                        Ok(())
                    }
                    fn rank(__xml_name:#x::Name<'_>)->#x::Match{
                        #cfg #rank
                    }
                    fn decoder()->impl ::core::ops::FnMut(#x::__private::FieldEvent<'_,'__xml_de,'_>)->::core::result::Result<Option<Self>,#x::DecodeError>{
                        #cfg #decoder
                    }
                }
            });
        }
        output
    }
}

fn runtime() -> Tokens {
    if let Ok(FoundCrate::Name(n)) = crate_name("xml") {
        let id = format_ident!("{n}");
        quote!(::#id)
    } else {
        quote!(::xml)
    }
}

fn choice_check(input: &DeriveInput, x: &Tokens) -> Option<Tokens> {
    matches!(input.data,Data::Enum(_)).then(||quote!{
        if __xml_out.name()!=#x::XmlElement::element_name(self){return Err(#x::EncodeError::InvalidValue);}
    })
}

fn decode_methods(vis: &syn::Visibility, x: &Tokens) -> Tokens {
    quote! {
                #[doc="Override policies for this type."]
                #vis fn decoder()->#x::DecoderBuilder<Self>{#x::DecoderBuilder::new()}
                #[doc="Decode with document metadata.\n\n# Errors\nReports invalid XML and mapping errors."]
                #vis fn capture_exact<'__xml_de>(input:&'__xml_de [u8])->::core::result::Result<#x::Decoded<'__xml_de,Self>,#x::DecodeError>
                where Self:#x::XmlDecode<'__xml_de>{Self::decoder().capture_exact(input)}
                #[doc="Decode a complete document.\n\n# Errors\nReports malformed XML and mapping failures."]
                #vis fn decode_exact<'__xml_de>(input:&'__xml_de [u8])->::core::result::Result<Self,#x::DecodeError>
                where Self:#x::XmlDecode<'__xml_de>{#x::from_slice(input)}
    }
}
