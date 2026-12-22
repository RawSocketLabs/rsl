use crate::fields::Field;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::{DeriveInput, Result};

/// Generate a required-by-default builder without introducing a binary codec dependency.
pub(super) fn generate(input: &DeriveInput, fields: &[Field], x: &Tokens) -> Result<Tokens> {
    let name = &input.ident;
    let vis = &input.vis;
    let builder = format_ident!("{name}Builder");
    let generics = &input.generics;
    let (ig, tg, wc) = generics.split_for_impl();
    let mut defaults = Vec::new();
    let mut checks = Tokens::new();
    let mut setters = Tokens::new();
    let mut values = Tokens::new();
    let ids: Vec<_> = fields.iter().map(|f| &f.id).collect();
    let types = fields.iter().map(|f| &f.ty);
    for f in fields {
        let id = &f.id;
        let ty = &f.ty;
        if f.needs_default() {
            defaults.push(quote!(#ty: ::core::default::Default));
        }
        if id == "build" {
            return Err(syn::Error::new_spanned(
                id,
                "builder setter conflicts with build; use no_builder",
            ));
        }
        if f.collection {
            let valid = f.valid(x, &quote!(result.#id));
            checks.extend(quote!(if !(#valid){return Err(#x::BuilderError(stringify!(#id)));}));
        }
        let missing = f
            .default()
            .unwrap_or_else(|| quote!(return Err(#x::BuilderError(stringify!(#id)))));
        setters.extend(quote! {
            #[doc=concat!("Supply the value of `",stringify!(#id),"`.")]
            #[must_use]
            #vis fn #id(mut self,value:#ty)->Self{self.#id=Some(value);self}
        });
        values.extend(quote!(#id:match self.#id{Some(v)=>v,None=>#missing},));
    }
    Ok(quote! {
        #[doc=concat!("Builder for `",stringify!(#name),"`.")]
        #vis struct #builder #generics #wc{#(#ids: ::core::option::Option<#types>),*}
        impl #ig #name #tg #wc{
            #[doc="Start with all fields unset."]
            #[must_use]
            #vis fn builder()->#builder #tg{#builder{#(#ids:None),*}}
        }
        impl #ig #builder #tg #wc{
            #setters
            #[doc="Build the value.\n\n# Errors\nReports the first missing or out-of-bounds field."]
            #vis fn build(self)->::core::result::Result<#name #tg,#x::BuilderError> where #(#defaults,)* {
                let result=#name{#values}; #checks Ok(result)
            }
        }
    })
}
