//! The derive that proves a struct's bytes are all initialized data.

use proc_macro2::TokenStream as Tokens;
use quote::{quote, quote_spanned};
use syn::spanned::Spanned;
use syn::{Data, DeriveInput, Error};

/// Does the struct promise a declaration-order layout? A `repr` with only
/// an alignment leaves field order to the compiler.
fn fixed_layout(input: &DeriveInput) -> syn::Result<bool> {
    let mut fixed = false;
    for attribute in input.attrs.iter().filter(|a| a.path().is_ident("repr")) {
        attribute.parse_nested_meta(|meta| {
            fixed |= meta.path.is_ident("C") || meta.path.is_ident("transparent");

            // Step over the number in align(N) and packed(N).
            if meta.input.peek(syn::token::Paren) {
                let content;
                syn::parenthesized!(content in meta.input);
                content.parse::<Tokens>()?;
            }
            Ok(())
        })?;
    }
    Ok(fixed)
}

pub(crate) fn expand(item: Tokens) -> syn::Result<Tokens> {
    let input = syn::parse2::<DeriveInput>(item)?;
    let name = &input.ident;
    let Data::Struct(data) = &input.data else {
        return Err(Error::new(
            name.span(),
            "Plain needs a struct: an enum or union does not accept every bit pattern",
        ));
    };
    if !input.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &input.generics,
            "Plain needs a struct without generics, so its layout is known here",
        ));
    }
    if !fixed_layout(&input)? {
        return Err(Error::new(
            name.span(),
            "add #[repr(C)] so the kernel and the host agree on the layout",
        ));
    }
    let types: Vec<_> = data.fields.iter().map(|field| &field.ty).collect();
    let checks = types
        .iter()
        .map(|ty| quote_spanned!(ty.span()=> plain::<#ty>();));
    let message =
        format!("{name} has padding: order its fields from widest to narrowest or name the gap");
    Ok(quote! {
        const _: () = {
            const fn plain<T: rsl_ebpf::Plain>() {}
            #(#checks)*
            ::core::assert!(
                ::core::mem::size_of::<#name>() == 0 #(+ ::core::mem::size_of::<#types>())*,
                #message
            );
        };

        // SAFETY: The layout is fixed, every field is Plain and the
        // assertion above excludes padding between or after them.
        unsafe impl rsl_ebpf::Plain for #name {}
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixed_layout_is_required() {
        for good in [
            quote!(
                #[repr(C)]
                struct A {
                    a: u64,
                }
            ),
            quote!(
                #[repr(transparent)]
                struct A(u64);
            ),
            quote!(
                #[repr(C, align(16))]
                struct A {
                    a: u64,
                    b: u64,
                }
            ),
            quote!(
                #[repr(align(8))]
                #[repr(C)]
                struct A {
                    a: u64,
                }
            ),
            quote!(
                #[repr(C, packed(2))]
                struct A {
                    a: u64,
                }
            ),
        ] {
            assert!(expand(good.clone()).is_ok(), "{good}");
        }
        for bad in [
            quote!(
                struct A {
                    a: u64,
                }
            ),
            quote!(
                #[repr(align(8))]
                struct A {
                    a: u64,
                }
            ),
            quote!(
                #[repr(packed)]
                struct A {
                    a: u64,
                }
            ),
        ] {
            let error = expand(bad).unwrap_err().to_string();
            assert!(error.contains("#[repr(C)]"), "{error}");
        }
    }

    #[test]
    fn types_with_invalid_bit_patterns_or_unknown_layouts_are_rejected() {
        for (bad, reason) in [
            (
                quote!(
                    #[repr(u8)]
                    enum A {
                        B,
                    }
                ),
                "needs a struct",
            ),
            (quote!(#[repr(C)] union A { a: u64 }), "needs a struct"),
            (
                quote!(
                    #[repr(C)]
                    struct A<T> {
                        a: T,
                    }
                ),
                "without generics",
            ),
        ] {
            let error = expand(bad).unwrap_err().to_string();
            assert!(error.contains(reason), "{error}");
        }
    }
}
