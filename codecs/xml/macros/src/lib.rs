//! Generates XML codecs for protocol data types.
#![forbid(unsafe_code)]
mod builder;
mod choice;
mod collection;
mod fields;
mod options;

use options::{Container, Kind};
use proc_macro::TokenStream;
use proc_macro_crate::{FoundCrate, crate_name};
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Fields, Result, ext::IdentExt, parse::Parser, parse_quote};

/// Generate XML element identity, content codecs and a named-field builder.
/// Use `read_only`, `write_only` or `no_builder` to omit generated operations.
/// `validate = check` accepts a function taking `&Self` and returning
/// `Result<(), &'static str>`. This generates `validate()` and `is_valid()`.
/// Normal typed encoding checks emitted values. Decoding and construction
/// keep representable values available for explicit inspection.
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
    let scalar = opts.kind != Kind::Child;
    let root = root_name(&opts, &input, &x)?;
    let (identity, rank, decode) = match &mut input.data {
        Data::Struct(s) => {
            let fields = fields::parse(&mut s.fields)?;
            inspect_fields(&input.attrs, &mut s.fields, &fields);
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
            (
                root.clone(),
                quote!(#x::__private::named(__xml_name,#root)),
                read,
            )
        }
        Data::Enum(e) => {
            let arms = choice::generate(e, &opts, &x, &mut enc, &mut dec)?;
            write = arms.write;
            if opts.kind == Kind::Text {
                build = arms.scalar.implement(&input, &opts, &x, &enc, &dec);
            }
            if scalar {
                (
                    root.clone(),
                    quote!(#x::__private::named(__xml_name,#root)),
                    arms.decode,
                )
            } else {
                (arms.identity, arms.rank, arms.decode)
            }
        }
        Data::Union(_) => return Err(syn::Error::new_spanned(name, "XML does not support unions")),
    };
    let (ig, tg, wc) = input.generics.split_for_impl();
    let (eg, _, ew) = enc.split_for_impl();
    let (dg, _, dw) = dec.split_for_impl();
    if opts.from.is_some() {
        build.extend(conversions(&input)?);
    }
    build.extend(validation_methods(&input, &opts));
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
        // Text enums check in encode_value, including attribute and list uses.
        let validation = (opts.kind != Kind::Text).then(|| opts.validation(&x, &quote!(__xml_out)));
        let methods = encode_methods(vis, &x);
        output.extend(quote!{
        impl #eg #x::XmlEncode for #name #tg #ew{
            fn xml_encode(&self,__xml_out:&mut #x::ElementWriter<'_>)->::core::result::Result<(),#x::EncodeError>{
                #validation #cfg match self{#(#write),*}
            }
        }
        impl #eg #name #tg #ew{
            #methods
        }
    });
    }
    if !opts.write_only {
        let methods = decode_methods(vis, &x);
        let trait_methods = decode_trait_methods(&x, &cfg, &decode);
        output.extend(quote! {
            impl #dg #x::XmlDecode<'__xml_de> for #name #tg #dw{
                #trait_methods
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
            let validation = opts.validation(x, &quote!(__xml_out));
            output.extend(quote!{
                impl #eg #x::__private::FlatEncode for #name #tg #ew {
                    fn claims<'__xml_borrow>(&'__xml_borrow self,__xml_claims:&mut #x::__private::Claims<'__xml_borrow>)->::core::result::Result<(),#x::EncodeError>{
                        #cfg #claims
                    }
                    fn attributes(&self,__xml_out:&mut #x::ElementWriter<'_>)->::core::result::Result<(),#x::EncodeError>{
                        #validation #cfg #attributes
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

fn decode_trait_methods(x: &Tokens, cfg: &Tokens, decode: &Tokens) -> Tokens {
    quote! {
            fn decode_str(__xml_text:&'__xml_de ::core::primitive::str)->::core::result::Result<Self,#x::DecodeError>
            where Self:#x::XmlElement {
                #x::Reader::from_text(__xml_text).decode_exact()
            }
            fn xml_decode(__xml_in:&mut #x::ElementReader<'__xml_de,'_>)->::core::result::Result<Self,#x::DecodeError>{
                #cfg __xml_in.configure(__xml_config)?; #decode
            }
    }
}

fn decode_methods(vis: &syn::Visibility, x: &Tokens) -> Tokens {
    quote! {
                #[doc="Override policies for this type."]
                #vis fn decoder()->#x::DecoderBuilder<Self>{#x::DecoderBuilder::new()}
                #[doc="Decode with document metadata.\n\n# Errors\nReports invalid XML and mapping errors."]
                #vis fn capture_exact<'__xml_de>(input:&'__xml_de [u8])->::core::result::Result<#x::Decoded<'__xml_de,Self>,#x::DecodeError>
                where Self:#x::XmlDecode<'__xml_de>{Self::decoder().capture_exact(input)}
                #[doc="Decode the first complete element and return the unread suffix.\n\n# Errors\nReports incomplete XML and mapping failures."]
                #vis fn decode_prefix<'__xml_de>(input:&'__xml_de [u8])->::core::result::Result<(Self,&'__xml_de [u8]),#x::DecodeError>
                where Self:#x::XmlDecode<'__xml_de>{#x::decode_prefix(input)}
                #[doc="Decode a complete document.\n\n# Errors\nReports malformed XML and mapping failures."]
                #vis fn decode_exact<'__xml_de>(input:&'__xml_de [u8])->::core::result::Result<Self,#x::DecodeError>
                where Self:#x::XmlDecode<'__xml_de>{#x::from_slice(input)}
    }
}

fn root_name(opts: &Container, input: &DeriveInput, x: &Tokens) -> Result<Tokens> {
    let name = &input.ident;
    if opts.tag.is_some() != (opts.kind == Kind::Attribute && opts.xsi_type.is_none())
        || (opts.kind != Kind::Child && !matches!(input.data, Data::Enum(_)))
    {
        return Err(syn::Error::new_spanned(
            name,
            "use text, xsi_type or tag = \"type\", attribute on an enum",
        ));
    }
    let original = name.unraw().to_string();
    let local = opts
        .naming
        .name
        .as_ref()
        .map_or_else(|| quote!(#original), |expr| quote!(#expr));
    let root = quote!(#x::Name::new(__xml_config.ns,#local));

    Ok(root)
}

// Identical input types cannot select a variant. Rust coherence also rejects
// overlapping generic instantiations or aliases that syntax cannot resolve.
fn conversions(input: &DeriveInput) -> Result<Tokens> {
    let name = &input.ident;
    let (ig, tg, wc) = input.generics.split_for_impl();
    let mut candidates = Vec::new();
    match &input.data {
        Data::Enum(e) => {
            for v in &e.variants {
                let id = &v.ident;
                candidates.push((quote!(Self::#id), &v.fields));
            }
        }
        Data::Struct(s) if s.fields.len() == 1 => candidates.push((quote!(Self), &s.fields)),
        _ => {
            return Err(syn::Error::new_spanned(
                name,
                "from requires an enum or a single-field struct",
            ));
        }
    }
    let mut unique = std::collections::BTreeMap::new();
    for (ctor, fields) in candidates {
        if fields.len() != 1 {
            continue;
        }
        let field = fields.iter().next().unwrap();
        let ty = &field.ty;
        let expr = field
            .ident
            .as_ref()
            .map_or_else(|| quote!(#ctor(value)), |id| quote!(#ctor{#id:value}));
        unique
            .entry(quote!(#ty).to_string())
            .and_modify(|arm| *arm = Tokens::new())
            .or_insert_with(|| {
                quote! {
                    impl #ig ::core::convert::From<#ty> for #name #tg #wc{
                        fn from(value:#ty)->Self{#expr}
                    }
                }
            });
    }
    Ok(unique.into_values().collect())
}

fn validation_methods(input: &DeriveInput, opts: &Container) -> Option<Tokens> {
    let (ig, tg, wc) = input.generics.split_for_impl();
    let name = &input.ident;
    let vis = &input.vis;
    opts.validate.as_ref().map(|validate| quote! {
            impl #ig #name #tg #wc {
                #[doc="Check this model’s current protocol values.\n\n# Errors\nReturns the reason supplied by the model validator."]
                #vis fn validate(&self) -> ::core::result::Result<(), &'static str> {
                    (#validate)(self)
                }
                #[doc="Run this model’s protocol check again."]
                #[must_use]
                #vis fn is_valid(&self) -> bool { self.validate().is_ok() }
            }
    })
}

fn encode_methods(vis: &syn::Visibility, x: &Tokens) -> Tokens {
    quote! {
                #[doc="Write a document.\n\n# Errors\nPropagates encoder failures."]
                #vis fn encode(&self,out:&mut #x::Writer<'_>)->::core::result::Result<(),#x::EncodeError>{#x::XmlEncode::encode(self,out)}
                #[doc="Append a document.\n\n# Errors\nPropagates encoder failures."]
                #vis fn encode_into(&self,out:&mut #x::__private::Vec<u8>)->::core::result::Result<(),#x::EncodeError>{#x::XmlEncode::encode_into(self,out)}
                #[doc="Write a document to a slice.\n\n# Errors\nReports capacity and encoder failures."]
                #vis fn encode_slice(&self,out:&mut [u8])->::core::result::Result<usize,#x::EncodeError>{#x::XmlEncode::encode_slice(self,out)}
                #[doc="Encode a UTF-8 document.\n\n# Errors\nPropagates XML encoding failures."]
                #vis fn to_bytes(&self)->::core::result::Result<#x::__private::Vec<u8>,#x::EncodeError>{#x::to_vec(self)}
                #[doc="Encode an XML string.\n\n# Errors\nPropagates XML encoding failures."]
                #vis fn to_xml(&self)->::core::result::Result<#x::__private::String,#x::EncodeError>{#x::XmlEncode::to_xml(self)}
    }
}

/// Pass resolved locations only to types requesting schema inspection.
fn inspect_fields(attrs: &[syn::Attribute], shape: &mut Fields, fields: &[fields::Field]) {
    let inspect = attrs
        .iter()
        .filter(|a| a.path().is_ident("derive"))
        .any(|a| {
            a.parse_args_with(
                syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
            )
            .is_ok_and(|paths| {
                paths
                    .iter()
                    .any(|p| p.segments.last().is_some_and(|s| s.ident == "Schema"))
            })
        });
    if inspect {
        for (field, mapping) in shape.iter_mut().zip(fields) {
            if mapping.opts.skip_read && mapping.opts.skip_write {
                continue;
            }
            let location = match mapping.opts.kind {
                Kind::Child => quote!(Child),
                Kind::Attribute => quote!(Attribute),
                Kind::Element => quote!(Element),
                Kind::Text => quote!(Text),
                Kind::Wrapped => quote!(Wrapped),
                Kind::Flatten => quote!(Flatten),
            };
            field.attrs.push(parse_quote!(#[__schema_xml(#location)]));
        }
    }
}
