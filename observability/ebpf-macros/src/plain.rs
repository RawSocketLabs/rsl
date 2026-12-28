//! The derive that proves a struct's bytes are all initialized data.

use proc_macro2::TokenStream as Tokens;
use quote::{quote, quote_spanned};
use syn::spanned::Spanned;
use syn::{Data, DeriveInput, Error, Fields};

/// What the `repr` attributes of a struct promise.
#[derive(Default)]
struct Layout {
    /// Members are in the order of their declaration. A `repr` with only an
    /// alignment leaves the order to the compiler.
    fixed: bool,

    /// Members can be at addresses that do not suit their types.
    packed: bool,
}

fn layout(input: &DeriveInput) -> syn::Result<Layout> {
    let mut layout = Layout::default();
    for attribute in input.attrs.iter().filter(|a| a.path().is_ident("repr")) {
        attribute.parse_nested_meta(|meta| {
            layout.fixed |= meta.path.is_ident("C") || meta.path.is_ident("transparent");
            layout.packed |= meta.path.is_ident("packed");

            // Step over the number in align(N) and packed(N).
            if meta.input.peek(syn::token::Paren) {
                let content;
                syn::parenthesized!(content in meta.input);
                content.parse::<Tokens>()?;
            }
            Ok(())
        })?;
    }
    Ok(layout)
}

/// A struct with the place of each member, for `Slot::parts` of a producer.
fn split(input: &DeriveInput, fields: &Fields) -> Tokens {
    let name = &input.ident;
    let members: Vec<_> = fields.members().collect();
    let types: Vec<_> = fields.iter().map(|field| &field.ty).collect();
    let visibilities = fields.iter().map(|field| &field.vis);
    let names = fields.iter().map(|field| field.ident.as_ref());
    let names = names.map(|name| name.map(|name| quote!(#name:)));
    let places = quote!(#(#visibilities #names rsl_ebpf::producer::maps::Slot<#types>),*);
    let places = match fields {
        Fields::Named(_) => quote!({ #places }),
        Fields::Unnamed(_) => quote!((#places);),
        Fields::Unit => quote!(;),
    };
    quote! {
        rsl_ebpf::__producer! {
            const _: () = {
                /// The place of each member.
                #[derive(Clone, Copy)]
                #[allow(dead_code, missing_docs)]
                pub struct __Parts #places

                impl rsl_ebpf::producer::maps::Split for #name {
                    type Parts = __Parts;

                    #[inline(always)]
                    fn split(slot: rsl_ebpf::producer::maps::Slot<Self>) -> __Parts {
                        __Parts {#(
                            // SAFETY: The member has this type and offset,
                            // and the struct is not packed.
                            #members: unsafe {
                                slot.member::<#types>(::core::mem::offset_of!(#name, #members))
                            },
                        )*}
                    }

                    #[inline(always)]
                    fn id() -> u64 {
                        #[unsafe(link_section = ".rodata.rsl.objects")]
                        static OBJECT: rsl_ebpf::producer::Object<
                            { rsl_ebpf::producer::object_words::<#name>() },
                        > = rsl_ebpf::producer::Object::new::<#name>();
                        OBJECT.id()
                    }
                }
            };
        }
    }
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
    let text = name.to_string();
    let layout = layout(&input)?;
    if !layout.fixed {
        return Err(Error::new(
            name.span(),
            "add #[repr(C)] so the kernel and the host agree on the layout",
        ));
    }
    let types: Vec<_> = data.fields.iter().map(|field| &field.ty).collect();
    let members: Vec<_> = data.fields.members().collect();
    let split = (!layout.packed).then(|| split(&input, &data.fields));
    let fill = (!layout.packed).then(|| {
        quote! {
            #[inline(always)]
            unsafe fn fill(to: *mut Self, from: &Self) {
                // SAFETY: The caller promises the place of the struct, and so
                // that of each member. The struct is not packed.
                unsafe {#(
                    <#types as rsl_ebpf::Plain>::fill(&raw mut (*to).#members, &from.#members);
                )*}
            }
        }
    });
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
        unsafe impl rsl_ebpf::Plain for #name {
            const FIELDS: rsl_ebpf::fields::Fields = rsl_ebpf::fields::Fields::NONE
                #(.with(
                    ::core::mem::offset_of!(#name, #members),
                    <#types as rsl_ebpf::Plain>::FIELDS,
                ))*;

            const NAME: rsl_ebpf::fields::Name = rsl_ebpf::fields::Name::rust(
                #text,
                ::core::concat!(
                    ::core::module_path!(), ":", ::core::line!(), ":", ::core::column!()
                ),
            );

            #fill
        }

        #split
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
    fn only_aligned_members_have_places_of_their_own() {
        for (repr, places) in [(quote!(C), true), (quote!(C, packed(2)), false)] {
            let item = quote!(
                #[repr(#repr)]
                struct A {
                    a: u64,
                }
            );
            let source = expand(item).unwrap().to_string();
            assert_eq!(source.contains("Split"), places, "{repr}");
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
