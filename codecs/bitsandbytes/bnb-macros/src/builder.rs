//! Shared builder generation for `#[derive(Builder)]`.
//!
//! The same generator serves two entry points:
//! - the standalone derive on a **plain** struct (fields visible to the derive);
//! - the `#[bitfield]` **intercept** (the attribute macro generates the builder
//!   from the logical fields, *before* it collapses the struct to one integer,
//!   since a real derive could no longer see them).
//!
//! Both produce a `FooBuilder` with `Option`-tracked fields, fluent setters, and
//! a `build()` that returns `Err(BuilderError)` for the first unset **required**
//! field (every field is required unless it carries `#[builder(default)]`).

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{ToTokens, format_ident, quote};
use syn::ext::IdentExt;
use syn::parse_macro_input;
use syn::{Attribute, Data, DeriveInput, Expr, Fields, Ident, Type, Visibility};

/// How an unset field is resolved in `build()`.
// A few short-lived values at macro-expansion time; size is irrelevant.
#[allow(clippy::large_enum_variant)]
#[derive(Clone)]
pub(crate) enum FieldDefault {
    /// No `#[builder]`: required — `build()` errors if unset.
    Required,

    /// `#[builder(default)]`: `Default::default()` if unset.
    DefaultTrait,

    /// `#[builder(default = expr)]`: `expr` if unset.
    DefaultExpr(Expr),
}

/// A field the builder exposes.
pub(crate) struct BField {
    /// Name used for the generated setter and construction expression.
    pub ident: Ident,

    /// Logical value type accepted by the setter.
    pub ty: Type,

    /// How build resolves an omitted value.
    pub default: FieldDefault,

    /// Keep state-sensitive setters within the defining module.
    pub private: bool,
}

/// How `build()` constructs the value from the resolved fields.
#[derive(Clone, Copy)]
pub(crate) enum BuildKind {
    /// A `#[bitfield]` type: `Foo::new().with_field(v)…`.
    Bitfield,

    /// A plain struct: `Foo { field: v, … }`.
    Plain,
}

/// Emit dispatch at a concrete field site, not in a generic helper (where Rust
/// would select the opaque fallback before monomorphization).
pub(crate) fn normalize_field(ty: &Type, value: &TokenStream2) -> TokenStream2 {
    let bnb = crate::bnb_path();
    let probe = Ident::new("__bnb_normalize_probe", proc_macro2::Span::mixed_site());
    quote! {
        {
            use #bnb::__private::NormalizeDispatch as _;
            let #probe = #bnb::__private::NormalizeProbe::<#ty>(::core::marker::PhantomData);
            (&#probe).normalize(#value);
        }
    }
}

/// Shared implementation envelope for structs and field-based enums.
pub(crate) fn normalizer_impl(name: &Ident, body: &TokenStream2) -> TokenStream2 {
    let bnb = crate::bnb_path();
    quote! {
        impl #bnb::NormalizeEnumAliases for #name {
            fn normalize_enum_aliases(&mut self) {
                #body
            }
        }
    }
}

/// Apply field defaults and setter visibility; return whether this attribute was consumed.
pub(crate) fn parse_builder_attr(
    attr: &Attribute,
    default: &mut FieldDefault,
    private: &mut bool,
) -> syn::Result<bool> {
    if !attr.path().is_ident("builder") {
        return Ok(false);
    }
    attr.parse_nested_meta(|meta| {
        if meta.path.is_ident("default") {
            if meta.input.peek(syn::Token![=]) {
                let expr: Expr = meta.value()?.parse()?;
                *default = FieldDefault::DefaultExpr(expr);
            } else {
                *default = FieldDefault::DefaultTrait;
            }
            Ok(())
        } else if meta.path.is_ident("private") {
            *private = true;
            Ok(())
        } else {
            Err(meta.error("expected `default`, `default = <expr>` or `private`"))
        }
    })?;
    Ok(true)
}

/// An opt-in private assembly method and the extra derives requested for its builder.
#[derive(Default)]
pub(crate) struct Assembly {
    /// Error returned by the optional validated build method.
    error: Option<syn::Path>,

    /// Traits derived alongside `Default` on the generated field storage.
    derives: Vec<syn::Path>,

    /// Consumer provides the finish method around private assembly.
    custom_build: bool,

    /// Initial consumer-owned state for a state-preserving builder.
    state: Option<Type>,
}

impl Assembly {
    /// Consume the container attribute so attribute macros can emit a clean struct.
    pub(crate) fn take(attrs: &mut Vec<Attribute>) -> syn::Result<Option<Self>> {
        let is_assembly = |attr: &Attribute| attr.path().is_ident("builder");
        let Some(index) = attrs.iter().position(is_assembly) else {
            return Ok(None);
        };
        let attr = attrs.remove(index);
        if let Some(duplicate) = attrs.iter().find(|attr| is_assembly(attr)) {
            return Err(syn::Error::new_spanned(duplicate, "duplicate `builder`"));
        }
        let mut options = Self::default();
        if !matches!(attr.meta, syn::Meta::Path(_)) {
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("derive") {
                    meta.parse_nested_meta(|item| {
                        options.derives.push(item.path);
                        Ok(())
                    })
                } else if meta.path.is_ident("custom_build") && !options.custom_build {
                    options.custom_build = true;
                    Ok(())
                } else if meta.path.is_ident("state") && options.state.is_none() {
                    options.state = Some(meta.value()?.parse()?);
                    Ok(())
                } else if meta.path.is_ident("error") && options.error.is_none() {
                    options.error = Some(meta.value()?.parse()?);
                    Ok(())
                } else {
                    Err(meta.error(
                        "expected `error = Type`, `derive(...)`, `custom_build` or `state = Type`",
                    ))
                }
            })?;
        }
        if options.error.is_some() && (options.custom_build || options.state.is_some()) {
            return Err(syn::Error::new_spanned(
                attr,
                "a custom or stateful finish cannot also generate a validated build",
            ));
        }
        Ok(Some(options))
    }

    /// A custom, typed, or stateful finish owns validation itself.
    pub(crate) fn private_finish(&self) -> bool {
        self.custom_build || self.error.is_some() || self.state.is_some()
    }

    /// Generate the validated build method when the caller supplies its error type.
    fn build_method(&self, name: &Ident, vis: &Visibility) -> Option<TokenStream2> {
        let error = self.error.as_ref()?;
        Some(quote! {
            /// Assemble the fields and validate the value.
            ///
            /// # Errors
            /// Returns a missing-field or validation error.
            #vis fn build(self) -> ::core::result::Result<#name, #error> {
                let value = self.assemble()?;
                value.validate()?;
                ::core::result::Result::Ok(value)
            }

        })
    }
}

/// Report collisions only with methods or storage generated in the selected mode.
fn check_names(
    fields: &[BField],
    finish: &str,
    validated: bool,
    stateful: bool,
) -> syn::Result<()> {
    let mut reserved = vec![finish];
    if validated {
        reserved.push("build");
    }
    if stateful {
        reserved.extend(["map_state", "builder_state"]);
    }
    let description = if reserved.len() == 1 {
        format!("the builder's own `{finish}()`")
    } else {
        "a generated builder method or state field".to_owned()
    };
    let mut names = crate::GeneratedNames::new(&reserved, &description);
    for f in fields {
        names.claim(&f.ident, &f.ident.unraw().to_string(), "its builder setter")?;
    }
    Ok(())
}

/// Generates the builder type, `Foo::builder()`, the setters, and `build()`.
///
/// `post_build`, when present, is spliced into `build()` after the value is
/// constructed into the local `__bnb_value` and before it is returned (e.g. to run
/// a soundness validator, `__bnb_value.validate()?;`). It must be a
/// statement (or statements) and may use `?` to short-circuit with a
/// [`bnb::BuilderError`](::bnb::BuilderError).
///
/// # Errors
/// A setter collides with the generated finish method (`build` or `assemble`).
pub(crate) fn generate(
    name: &Ident,
    vis: &Visibility,
    fields: &[BField],
    kind: BuildKind,
    post_build: Option<&TokenStream2>,
    assembly: Option<&Assembly>,
) -> syn::Result<TokenStream2> {
    let bnb = crate::bnb_path();
    let state = assembly.and_then(|options| options.state.as_ref());
    let private_finish = assembly.is_some_and(Assembly::private_finish);
    let (finish, visibility) = if private_finish {
        ("assemble", Visibility::Inherited)
    } else {
        ("build", vis.clone())
    };
    let derives = assembly.map_or(&[][..], |options| options.derives.as_slice());
    let build_method = assembly.and_then(|options| options.build_method(name, vis));
    check_names(fields, finish, build_method.is_some(), state.is_some())?;
    let finish = format_ident!("{finish}");
    let must_use = assembly.map(|_| quote!(#[must_use]));
    let builder_name = format_ident!("{}Builder", name);
    let idents: Vec<&Ident> = fields.iter().map(|f| &f.ident).collect();
    let resolve = fields.iter().map(|f| {
        let id = &f.ident;
        let id_str = crate::printed(id);
        match &f.default {
            FieldDefault::Required => quote! {
                let #id = self.#id.ok_or_else(
                    || #bnb::BuilderError::missing_field(#id_str),
                )?;
            },
            FieldDefault::DefaultTrait => quote!(let #id = self.#id.unwrap_or_default();),
            FieldDefault::DefaultExpr(e) => quote!(let #id = self.#id.unwrap_or_else(|| #e);),
        }
    });

    let construct = match kind {
        BuildKind::Bitfield => {
            let withs = fields.iter().map(|f| {
                let id = &f.ident;
                let with = format_ident!("with_{}", id);
                quote!(.#with(#id))
            });
            quote!(#name::new() #(#withs)*)
        }
        BuildKind::Plain => quote!({
            let mut __bnb_value = #name { #( #idents ),* };
            #bnb::NormalizeEnumAliases::normalize_enum_aliases(&mut __bnb_value);
            __bnb_value
        }),
    };

    let tys = fields.iter().map(|field| &field.ty);
    let setter_vis = fields
        .iter()
        .map(|field| if field.private { None } else { Some(vis) });
    let state = state.map(|initial| (initial, fresh_state_ident(name, fields, initial)));
    let storage = builder_storage(
        &builder_name,
        vis,
        fields,
        derives,
        state.as_ref(),
        must_use.as_ref(),
    );
    let state_param = state.as_ref().map(|(_, param)| quote!(<#param>));
    let (output, value) = if let Some((_, param)) = &state {
        (
            quote!((#name, #param)),
            quote!((__bnb_value, self.builder_state)),
        )
    } else {
        (quote!(#name), quote!(__bnb_value))
    };
    Ok(quote! {
        impl #name {
            #[doc = concat!("Returns a builder for [`", stringify!(#name), "`].")]
            #vis fn builder() -> #builder_name {
                // By trait path: a field named `default` has an inherent setter of that name.
                <#builder_name as ::core::default::Default>::default()
            }
        }

        #storage
        impl #state_param #builder_name #state_param {
            #(
                #[doc = concat!("Sets `", stringify!(#idents), "`.")]
                #setter_vis fn #idents(mut self, value: #tys) -> Self {
                    self.#idents = ::core::option::Option::Some(value);
                    self
                }
            )*

            #build_method

            /// Resolves required fields and defaults, normalizes enum aliases and runs any configured validator.
            /// Returns the first unset required field before normalization or validation.
            #visibility fn #finish(self) -> ::core::result::Result<#output, #bnb::BuilderError> {
                #(#resolve)*
                let __bnb_value = #construct;
                #post_build
                ::core::result::Result::Ok(#value)
            }
        }
    })
}

/// Choose a generic name outside the caller's types and default expressions.
fn fresh_state_ident(name: &Ident, fields: &[BField], initial: &Type) -> Ident {
    let mut input = quote!(#name #initial);
    for field in fields {
        field.ty.to_tokens(&mut input);
        if let FieldDefault::DefaultExpr(expr) = &field.default {
            expr.to_tokens(&mut input);
        }
    }
    let input = input.to_string();
    let mut candidate = String::from("__BnbState");
    while input.contains(&candidate) {
        candidate.push('_');
    }
    format_ident!("{candidate}")
}

/// Declare field storage, construct the initial builder, and move fields through state transitions.
fn builder_storage(
    builder: &Ident,
    vis: &Visibility,
    fields: &[BField],
    derives: &[syn::Path],
    state: Option<&(&Type, Ident)>,
    must_use: Option<&TokenStream2>,
) -> TokenStream2 {
    let ids: Vec<_> = fields.iter().map(|field| &field.ident).collect();
    let types = fields.iter().map(|field| &field.ty);
    let param = state.map(|(initial, param)| quote!(<#param = #initial>));
    let state_field = state.map(|(_, param)| quote!(builder_state: #param,));
    let default_derive = state.is_none().then(|| quote!(Default,));
    let state_impl = state.map(|(_, param)| quote! {
        impl ::core::default::Default for #builder {
            fn default() -> Self {
                Self {
                    builder_state: ::core::default::Default::default(),
                    #(#ids: ::core::option::Option::None,)*
                }
            }
        }

        impl<#param> #builder<#param> {
            /// Move to the next builder state, preserving all supplied fields.
            fn map_state<__BnbNext>(self, transition: impl ::core::ops::FnOnce(#param) -> __BnbNext) -> #builder<__BnbNext> {
                #builder {
                    builder_state: transition(self.builder_state),
                    #(#ids: self.#ids,)*
                }
            }
        }
    });

    quote! {
        /// Required-by-default field builder.
        #must_use
        #[derive(#default_derive #(#derives),*)]
        #vis struct #builder #param {
            #state_field
            #(
                #[doc = concat!("Value supplied for `", stringify!(#ids), "`; unset until its setter is called.")]
                #ids: ::core::option::Option<#types>,
            )*
        }
        #state_impl
    }
}

/// The standalone `#[derive(Builder)]` entry, for plain (non-`#[bitfield]`)
/// structs.
pub(crate) fn expand_derive(item: TokenStream) -> TokenStream {
    let mut input = parse_macro_input!(item as DeriveInput);
    match expand_derive_inner(&mut input) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn expand_derive_inner(input: &mut DeriveInput) -> syn::Result<TokenStream2> {
    let named = match &input.data {
        Data::Struct(s) => match &s.fields {
            Fields::Named(n) => n,
            _ => {
                return Err(syn::Error::new_spanned(
                    &input.ident,
                    "Builder requires a struct with named fields",
                ));
            }
        },
        _ => {
            return Err(syn::Error::new_spanned(
                &input.ident,
                "Builder can only derive for structs",
            ));
        }
    };

    let mut fields = Vec::new();
    for f in &named.named {
        let ident = f.ident.clone().expect("named field");
        let ty = f.ty.clone();
        let mut default = FieldDefault::Required;
        let mut private = false;
        for attr in &f.attrs {
            parse_builder_attr(attr, &mut default, &mut private)?;
        }
        fields.push(BField {
            ident,
            ty,
            default,
            private,
        });
    }

    let mut normalize = Vec::new();
    for field in &named.named {
        if crate::bitstream::field_normalizes_aliases(field)? {
            let id = &field.ident;
            normalize.push(normalize_field(&field.ty, &quote!(&mut self.#id)));
        }
    }
    let normalizer = normalizer_impl(&input.ident, &quote!(#(#normalize)*));
    let assembly = Assembly::take(&mut input.attrs)?;
    let builder = generate(
        &input.ident,
        &input.vis,
        &fields,
        BuildKind::Plain,
        None,
        assembly.as_ref(),
    )?;
    Ok(quote!(#normalizer #builder))
}
