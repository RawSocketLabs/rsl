//! Expand literal shorthand into the ordinary const builder.
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Error, Expr, ExprPath, ItemConst, Lit, LitStr, Result, parse_quote};

pub(super) fn expand(constructor: &ExprPath, mut item: ItemConst) -> Result<TokenStream> {
    let wire = macro_support::runtime("codec")?;
    let mut expr = &mut *item.expr;
    while let Expr::MethodCall(call) = expr {
        let (arity, construct) = match call.method.to_string().as_str() {
            "accept" => (2, true),
            "accept_canonical" => (3, true),
            "canonical" => (2, false),
            "reject" => (1, false),
            _ => {
                return Err(Error::new_spanned(
                    &call.method,
                    "expected a case declaration",
                ));
            }
        };
        if call.args.len() != arity {
            return Err(Error::new_spanned(
                &call.method,
                format!("expected {arity} arguments"),
            ));
        }
        let input = &mut call.args[0];
        if let Expr::Lit(literal) = input {
            *input = match &literal.lit {
                Lit::Str(text) => parse_quote!(#wire::Input::String(#text)),
                Lit::Int(number) if number.suffix().is_empty() => {
                    let decimal = number.base10_parse::<u128>()?.to_string();
                    let text = LitStr::new(&decimal, number.span());
                    parse_quote!(#wire::Input::Number(#text))
                }
                _ => {
                    return Err(Error::new_spanned(
                        literal,
                        "expected an unsuffixed unsigned integer or string literal",
                    ));
                }
            };
        }
        if construct {
            let expected = &mut call.args[1];
            *expected = syn::parse2(quote!(#constructor(#expected)))?;
        }
        expr = &mut call.receiver;
    }
    Ok(quote!(#item))
}
