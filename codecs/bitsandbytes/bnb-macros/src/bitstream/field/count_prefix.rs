//! Construction checks for adjacent element counts.

use proc_macro2::TokenStream as TokenStream2;
use quote::quote;

use super::parse_field_br;

/// Keep construction and explicit revalidation on the encoder's checked conversion.
pub(in crate::bitstream) fn count_checks(
    name: &syn::Ident,
    fields: &syn::FieldsNamed,
) -> syn::Result<TokenStream2> {
    let bnb = crate::bnb_path();
    let mut checks = TokenStream2::new();
    for field in &fields.named {
        let Some(prefix) = parse_field_br(field)?.count_prefix else {
            continue;
        };
        let id = field.ident.as_ref().expect("named field");
        let error = format!("{} exceeds its wire length", crate::printed(id));
        checks.extend(quote! {
            if <#prefix as #bnb::__private::CountPrefix>::try_from_count(self.#id.len()).is_err() {
                return ::core::result::Result::Err(#bnb::__private::String::from(#error));
            }
        });
    }
    if checks.is_empty() {
        return Err(syn::Error::new_spanned(
            name,
            "`validate_counts` needs at least one `count_prefix` field",
        ));
    }
    Ok(checks)
}
