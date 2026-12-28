//! Functions with a signature of their own that one program calls and
//! another can provide.

use proc_macro2::{Span, TokenStream as Tokens};
use quote::{format_ident, quote, quote_spanned};
use syn::spanned::Spanned;
use syn::{Error, ItemFn, Pat, PatType, ReturnType};

use crate::entry::{documentation, ordinary, typed};
use crate::export::{distinct, on_bpf};
use crate::target::Target;

/// Registers that carry arguments.
const MOST: usize = 5;

/// Parse and check a function under one of the two attributes.
fn function(name: &str, item: Tokens) -> syn::Result<ItemFn> {
    let function = syn::parse2::<ItemFn>(item).map_err(|error| {
        let reason = format!("#[{name}] expects a function: {error}");
        Error::new(error.span(), reason)
    })?;
    ordinary(name, &function.sig)?;
    let arguments = typed(name, &function.sig)?;
    if let Some(extra) = arguments.get(MOST) {
        let reason = format!("#[{name}] permits at most {MOST} parameters: put more in a struct");
        return Err(Error::new_spanned(extra, reason));
    }

    // Another function of the same name would hide this one from the kernel.
    let inline = |attribute: &&syn::Attribute| attribute.path().is_ident("inline");
    if let Some(attribute) = function.attrs.iter().find(inline) {
        let reason = format!("#[{name}] decides this: the kernel needs a separate function");
        return Err(Error::new_spanned(attribute, reason));
    }
    Ok(function)
}

/// Different for every function of an object, whose names are unique.
/// This is FNV-1a, because the standard hashers can change.
fn number(name: &str) -> u64 {
    name.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The signature in the types that the kernel compares, and the conversions
/// around the user's function.
struct Exchange<'a> {
    function: &'a ItemFn,
    arguments: Vec<&'a PatType>,
    output: Tokens,
}

impl<'a> Exchange<'a> {
    fn new(name: &str, function: &'a ItemFn) -> syn::Result<Self> {
        let output = match &function.sig.output {
            ReturnType::Default => quote!(()),
            ReturnType::Type(_, ty) => quote!(#ty),
        };
        Ok(Self {
            function,
            arguments: typed(name, &function.sig)?,
            output,
        })
    }

    /// Names for the parameters outside the user's function: the user's own,
    /// unless they are patterns or would hide the function.
    fn names(&self) -> Vec<syn::Ident> {
        let name = |(index, argument): (usize, &&PatType)| match &*argument.pat {
            Pat::Ident(pattern) if pattern.ident != self.function.sig.ident => {
                pattern.ident.clone()
            }
            _ => format_ident!("arg{index}", span = Span::mixed_site()),
        };
        self.arguments.iter().enumerate().map(name).collect()
    }

    /// The function that the kernel sees.
    fn exported(&self) -> Tokens {
        let function = self.function;
        let name = &function.sig.ident;
        let output = &self.output;
        let number = number(&name.to_string());
        let names = self.names();
        let parameters = self.arguments.iter().zip(&names).map(|(argument, name)| {
            let ty = &argument.ty;
            let span = Span::call_site().located_at(ty.span());
            quote_spanned!(span=> #name: <#ty as rsl_ebpf::producer::Shared>::Raw)
        });
        let received = self.arguments.iter().zip(&names).map(|(argument, name)| {
            let ty = &argument.ty;
            let span = Span::call_site().located_at(ty.span());
            quote_spanned! {span=>
                // SAFETY: The verifier checks each pointer that a caller
                // passes, for the size of this type. It permits null.
                let ::core::option::Option::Some(#name) = (unsafe {
                    <#ty as rsl_ebpf::producer::Received<'_>>::receive(&#name)
                }) else {
                    return ::core::default::Default::default();
                };
            }
        });
        quote! {
            unsafe extern "C" fn #name(
                #(#parameters),*
            ) -> <#output as rsl_ebpf::producer::Answer>::Raw {
                #[inline(always)]
                #function
                rsl_ebpf::producer::exchangeable::<#number>();
                #(#received)*
                <#output as rsl_ebpf::producer::Answer>::give(#name(#(#names),*))
            }
        }
    }
}

pub(crate) fn replaceable(arguments: Tokens, item: Tokens) -> syn::Result<Tokens> {
    let own = "replaceable";
    if !arguments.is_empty() {
        let reason = format!("#[{own}] takes no arguments: the function's name identifies it");
        return Err(Error::new_spanned(arguments, reason));
    }
    let mut function = function(own, item)?;
    distinct(&function.sig.ident, ".text")?;

    // Visibility belongs to the wrapper, which other modules call.
    let vis = std::mem::replace(&mut function.vis, syn::Visibility::Inherited);
    let exchange = Exchange::new(own, &function)?;
    let exported = exchange.exported();
    let outer = documentation(&function.attrs);
    let name = &function.sig.ident;
    let names = exchange.names();
    let types: Vec<_> = exchange.arguments.iter().map(|a| &a.ty).collect();
    let output = &exchange.output;
    Ok(on_bpf(
        own,
        &quote! {
            #(#outer)*
            #[allow(clippy::inline_always)]
            #[inline(always)]
            #vis fn #name(#(#names: #types),*) -> #output {
                #[unsafe(no_mangle)]
                #[inline(never)]
                #exported

                // SAFETY: Each pointer comes from a reference or a context
                // that outlives the call.
                <#output as rsl_ebpf::producer::Answer>::take(unsafe {
                    #name(#(rsl_ebpf::producer::Shared::send(#names)),*)
                })
            }
        },
    ))
}

pub(crate) fn freplace(target: Tokens, item: Tokens) -> syn::Result<Tokens> {
    let own = "freplace";
    let target = Target::Name.resolve(own, target)?;
    let section = target.map_or_else(|| own.into(), |target| format!("{own}/{}", target.name));
    let mut function = function(own, item)?;
    distinct(&function.sig.ident, &section)?;
    function.vis = syn::Visibility::Inherited;
    let exported = Exchange::new(own, &function)?.exported();
    let outer = documentation(&function.attrs);
    Ok(on_bpf(
        own,
        &quote! {
            #(#outer)*
            #[doc = "\n\n# Safety\n\nOnly the kernel calls this, in place of the original."]
            #[unsafe(no_mangle)]
            #[unsafe(link_section = #section)]
            pub #exported
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(tokens: syn::Result<Tokens>) -> Result<String, String> {
        tokens
            .map(|tokens| tokens.to_string().replace(' ', ""))
            .map_err(|error| error.to_string())
    }

    #[test]
    fn a_replacement_is_a_program_in_the_section_of_its_target() {
        let item = quote!(
            pub fn better(question: u32, _: &Event) -> u32 {
                question
            }
        );
        let code = source(freplace(quote!(answer), item.clone())).unwrap();
        assert!(code.contains("link_section=\"freplace/answer\""), "{code}");
        assert!(code.contains("question:<u32as"), "{code}");
        assert!(code.contains("arg1:<&Eventas"), "{code}");
        let code = source(freplace(Tokens::new(), item)).unwrap();
        assert!(code.contains("link_section=\"freplace\""), "{code}");
    }

    #[test]
    fn a_replaceable_function_keeps_its_signature_and_exports_one_symbol() {
        let item = quote!(
            /// Doubles.
            pub(crate) fn twice(mut twice: u32) -> u32 {
                twice *= 2;
                twice
            }
        );
        let code = source(replaceable(Tokens::new(), item)).unwrap();
        assert!(code.contains("pub(crate)fntwice(arg0:u32)->u32"), "{code}");
        assert_eq!(code.matches("no_mangle").count(), 1, "{code}");
        assert!(
            code.contains("#[inline(never)]unsafeextern\"C\"fntwice"),
            "{code}"
        );
    }

    #[test]
    fn functions_that_the_kernel_cannot_exchange_are_refused() {
        for (item, reason) in [
            (
                quote!(
                    unsafe fn a() {}
                ),
                "ordinary safe function",
            ),
            (
                quote!(
                    fn a<T>() {}
                ),
                "ordinary safe function",
            ),
            (
                quote!(
                    fn a(&self) {}
                ),
                "not a method",
            ),
            (
                quote!(
                    fn a(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) {}
                ),
                "at most 5 parameters",
            ),
            (
                quote!(
                    #[inline(never)]
                    fn a() {}
                ),
                "decides this",
            ),
            (
                quote!(
                    static A: u32 = 0;
                ),
                "expects a function",
            ),
        ] {
            for expand in [replaceable, freplace] {
                let error = source(expand(Tokens::new(), item.clone())).unwrap_err();
                assert!(error.contains(reason), "{error}");
            }
        }
        let item = quote!(
            fn a() {}
        );
        let error = source(replaceable(quote!(b), item)).unwrap_err();
        assert!(error.contains("takes no arguments"), "{error}");
    }

    #[test]
    fn each_name_has_a_number_of_its_own() {
        assert_ne!(number("allow"), number("deny"));
        assert_eq!(number(""), 0xcbf2_9ce4_8422_2325);
    }
}
