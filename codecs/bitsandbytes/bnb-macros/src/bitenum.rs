//! Expansion of `#[derive(BitEnum)]`.
//!
//! Maps an enum to an integer discriminant of a fixed width (from
//! `#[bit_enum(WidthType)]`). Unit variants carry explicit or auto-incremented
//! discriminants; an optional `#[catch_all]` tuple variant captures any
//! unrecognized value, making decoding total and lossless (the dual-use
//! convention). Without a catch-all the variants must cover the whole width, or the
//! enum must be marked `#[bit_enum(.., closed)]` to assert a closed set — otherwise
//! it is a compile error, since the infallible `from_bits` (codec / `#[bitfield]`
//! getter) path would panic on an unknown discriminant.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{Data, DeriveInput, Fields, Ident, Token, Type, parse_macro_input};

/// Parsed `#[bit_enum(WidthType, bytes = …, closed)]`. `bytes = big|little` is accepted
/// (for source compatibility) but byte order is meaningful only on the wire — a
/// `BitEnum` is a discriminant value, so it is ignored here. `closed` asserts the
/// enum is a closed set (see the exhaustiveness check in [`expand_inner`]).
struct Args {
    /// Declared integer type or bit width of the discriminator.
    width: Type,

    /// `closed` — the author asserts no `#[catch_all]` is wanted even though the
    /// variants do not cover the whole width: an unknown discriminant is a contract
    /// violation (the checked `TryFrom` rejects it; the infallible path panics).
    closed: bool,
}

impl Parse for Args {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let width: Type = input.parse()?;
        let mut closed = false;
        while input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
            if input.is_empty() {
                break;
            }
            let key: Ident = input.parse()?;
            match key.to_string().as_str() {
                "closed" => closed = true,
                "bytes" => {
                    input.parse::<Token![=]>()?;
                    let val: Ident = input.parse()?;
                    match val.to_string().as_str() {
                        "big" | "little" => {}
                        other => {
                            return Err(syn::Error::new_spanned(
                                &val,
                                format!("expected `big` or `little`, got `{other}`"),
                            ));
                        }
                    }
                }
                _ => {
                    return Err(syn::Error::new_spanned(
                        &key,
                        "expected `bytes = big|little` or `closed`",
                    ));
                }
            }
        }
        Ok(Args { width, closed })
    }
}

pub(crate) fn expand(item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item as DeriveInput);
    match expand_inner(&input) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

// Keep the paired integer mappings and their generated impls together.
#[allow(clippy::too_many_lines)]
fn expand_inner(input: &DeriveInput) -> syn::Result<TokenStream2> {
    let bnb = crate::bnb_path();
    let name = &input.ident;

    // Locate the `#[bit_enum(...)]` attribute.
    let attr = input
        .attrs
        .iter()
        .find(|a| a.path().is_ident("bit_enum"))
        .ok_or_else(|| syn::Error::new_spanned(name, "missing #[bit_enum(WidthType)] attribute"))?;
    let args: Args = attr.parse_args()?;
    let width = &args.width;

    let Data::Enum(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            name,
            "BitEnum can only derive for enums",
        ));
    };

    // Partition variants into unit (discriminant) and a single catch-all.
    let mut unit: Vec<(Ident, u128)> = Vec::new();
    let mut catch_all: Option<Ident> = None;
    let mut next: Option<u128> = Some(0);

    for v in &data.variants {
        let is_catch = v.attrs.iter().any(|a| a.path().is_ident("catch_all"));
        if is_catch {
            if catch_all.is_some() {
                return Err(syn::Error::new_spanned(
                    &v.ident,
                    "only one #[catch_all] variant is allowed",
                ));
            }
            match &v.fields {
                Fields::Unnamed(f) if f.unnamed.len() == 1 => {}
                _ => {
                    return Err(syn::Error::new_spanned(
                        &v.ident,
                        "#[catch_all] must be a one-field tuple variant, e.g. `Custom(u4)`",
                    ));
                }
            }
            catch_all = Some(v.ident.clone());
            continue;
        }

        match &v.fields {
            Fields::Unit => {}
            _ => {
                return Err(syn::Error::new_spanned(
                    &v.ident,
                    "non-catch-all BitEnum variants must be unit variants",
                ));
            }
        }
        let disc = match &v.discriminant {
            Some((_, expr)) => parse_discriminant(expr)?,
            None => next.ok_or_else(|| {
                syn::Error::new_spanned(&v.ident, "implicit discriminant exceeds u128")
            })?,
        };
        if width_bits(width).is_some_and(|bits| bits < 128 && disc >= (1u128 << bits)) {
            return Err(syn::Error::new_spanned(
                &v.ident,
                "discriminant exceeds the declared bit width",
            ));
        }
        unit.push((v.ident.clone(), disc));
        next = disc.checked_add(1);
    }

    // Decode safety: `Bits::from_bits` is infallible and runs on the decode path (and
    // inside `#[bitfield]` getters), so an unknown discriminant with no `#[catch_all]`
    // has nowhere to go and panics. Require the author to either preserve unknowns
    // (catch-all, the dual-use default) or assert a closed set (`closed`) — unless the
    // unit variants already cover every value of the width, in which case the panic is
    // statically unreachable.
    if catch_all.is_none() && !args.closed {
        let covered = width_bits(width)
            .is_some_and(|bits| bits < 128 && (unit.len() as u128) == (1u128 << bits));
        if !covered {
            return Err(syn::Error::new_spanned(
                name,
                "this `BitEnum` has no `#[catch_all]` and its variants do not cover every \
                 value of its width, so decoding an unknown discriminant (on the codec path \
                 or in a `#[bitfield]` getter) would panic. Either add a catch-all variant \
                 (e.g. `#[catch_all] Other(<width>)`) to preserve unknown values — the \
                 dual-use default — or, if the set really is closed, write \
                 `#[bit_enum(<width>, closed)]` to assert it (the checked `TryFrom` still \
                 rejects unknowns; only the infallible path panics).",
            ));
        }
    }

    let vis = &input.vis;
    let bits_path = quote!(#bnb::__private::Bits);
    let discriminants = unit.iter().map(|(_, value)| value);
    let count = unit.len() as u128;
    let require_exhaustive = catch_all.is_none() && !args.closed;

    // into_bits: discriminant for unit variants; inner value for catch-all. The
    // conversions go through the const dispatch (not `Bits`) so the inherent pair
    // below is `const fn`; the trait impl delegates to it.
    let into_unit = unit.iter().map(|(id, disc)| quote!(#name::#id => #disc));
    let into_catch = catch_all.as_ref().map(|id| {
        let e = crate::const_into_bits(width, &quote!(v));
        quote!(#name::#id(v) => #e,)
    });

    // from_bits: match each discriminant; unknown -> catch-all or a panic (a `const fn`
    // can only panic with a literal message, hence `concat!` and no `{}` for the value).
    let name_str = crate::printed(name);
    let from_wild = if let Some(id) = &catch_all {
        let e = crate::const_from_bits(width, &quote!(__bnb_masked));
        quote!(#name::#id(#e))
    } else {
        quote!(panic!(concat!(
            "non-exhaustive BitEnum ",
            #name_str,
            " has no variant for discriminant (and no #[catch_all])"
        )))
    };
    let const_from_bits_body = from_bits_match(name, &unit, &from_wild);

    // The trait `from_bits` delegates to the inherent const version — except for a
    // no-catch-all enum, where it carries its own match so the *runtime* decode
    // path (a `closed` enum fed hostile input through the codec) keeps the
    // formatted, value-bearing panic a `const fn` cannot express. Both matches come
    // from `from_bits_match` over the same `unit` list, so they cannot drift.
    let trait_from_bits_body = if catch_all.is_some() {
        quote!(Self::__bnb_from_bits(raw))
    } else {
        from_bits_match(
            name,
            &unit,
            &quote!(unreachable!(
                "non-exhaustive BitEnum {} has no variant for discriminant {} and no #[catch_all]",
                #name_str, __bnb_masked
            )),
        )
    };

    // `From`/`TryFrom` against the primitive — `num_enum` parity.
    let conv = conv_impls(name, width, &unit, catch_all.is_some());
    // The field-codec delegations, so the enum is a `#[bin]` leaf field without `#[nested]`.
    let leaf_codec = crate::bits_leaf_codec_impl(name, &bnb);

    Ok(quote! {
        // Resolve the actual Bits width too: a type alias/name must not spoof uN coverage.
        const _: () = {
            let width = <#width as #bits_path>::BITS;
            assert!(width <= 128, "BitEnum width exceeds the carrier");
            #(assert!(width == 128 || #discriminants < (1u128 << width),
                "discriminant exceeds the declared bit width");)*
            if #require_exhaustive {
                assert!(width < 128 && #count == (1u128 << width),
                    "BitEnum variants do not cover the actual Bits width");
            }
        };
        impl #name {
            /// The low `Bits::BITS` bits: `from_bits` reads only those, so stray high bits
            /// never reach the discriminant match.
            const __BNB_MASK: u128 = {
                let width = <#width as #bits_path>::BITS;
                if width >= 128 { u128::MAX } else { (1u128 << width) - 1 }
            };

            // Const-dispatch seam (see `Bits`): the `Bits::from_bits`/`into_bits`
            // contract as inherent `const fn`s, so this enum works as a field of a
            // `#[bitfield]` whose accessors are `const`. The trait impl delegates
            // here, so the two can't drift.
            #[doc(hidden)]
            #[inline]
            #vis const fn __bnb_into_bits(self) -> u128 {
                match self {
                    #(#into_unit,)*
                    #into_catch
                }
            }

            #[doc(hidden)]
            #[inline]
            #vis const fn __bnb_from_bits(raw: u128) -> Self {
                #const_from_bits_body
            }
        }

        impl #bits_path for #name {
            const BITS: u32 = <#width as #bits_path>::BITS;

            #[inline]
            fn into_bits(self) -> u128 {
                self.__bnb_into_bits()
            }

            #[inline]
            fn from_bits(raw: u128) -> Self {
                #trait_from_bits_body
            }
        }

        impl #bnb::BitEnum for #name {}

        impl #bnb::NormalizeEnumAliases for #name {
            fn normalize_enum_aliases(&mut self) {
                *self = Self::__bnb_from_bits(self.__bnb_into_bits());
            }
        }

        #conv
        #leaf_codec
    })
}

/// A generated discriminant match over `raw: u128`: masks to the enum's width, then
/// yields the variant. `wild` is the expression for a value no unit variant claims; it
/// may read the masked value as `__bnb_masked`. Used by both `from_bits` bodies and by
/// `TryFrom<uN>`.
///
/// The match is over the value's four 32-bit limbs, never over the `u128` itself. LLVM
/// shrinks a switch on a non-native integer to the exact bit count its operand can take
/// (`i128` to `i3`), then sizes that switch's lookup table one entry short, so the
/// all-ones value decoded as discriminant 0 (`DESIGN.md` §8). It narrows a 32-bit switch
/// only to another standard width. The limbs above the enum's width are constant zero.
fn from_bits_match(name: &Ident, unit: &[(Ident, u128)], wild: &TokenStream2) -> TokenStream2 {
    let arms = unit.iter().map(|(id, disc)| {
        let [l3, l2, l1, l0] = limbs(*disc);
        quote!((#l3, #l2, #l1, #l0) => #name::#id)
    });
    quote! {
        let __bnb_masked: u128 = raw & Self::__BNB_MASK;
        match (
            (__bnb_masked >> 96) as u32,
            (__bnb_masked >> 64) as u32,
            (__bnb_masked >> 32) as u32,
            __bnb_masked as u32,
        ) {
            #(#arms,)*
            _ => #wild,
        }
    }
}

/// `value` as four 32-bit limbs, most significant first: the pattern [`from_bits_match`]
/// writes for a discriminant.
fn limbs(value: u128) -> [u32; 4] {
    [96, 64, 32, 0].map(|shift| ((value >> shift) & 0xFFFF_FFFF) as u32)
}

/// Emits primitive interop for a primitive-width enum (`u8`/`u16`/`u32`/`u64`/`u128`) —
/// the `num_enum` `IntoPrimitive`/`FromPrimitive`/`TryFromPrimitive` parity:
///
/// - `From<Enum> for uN` — always (every variant maps to a value);
/// - with a `#[catch_all]`, `From<uN> for Enum` — total, unknowns absorbed;
/// - without one, `TryFrom<uN> for Enum` — rejects unknown discriminants with
///   [`UnknownDiscriminant`](::bnb::UnknownDiscriminant).
///
/// A sub-byte width (`u4`) gets nothing — nest it in a `#[bitfield]`.
fn conv_impls(
    name: &Ident,
    width: &Type,
    unit: &[(Ident, u128)],
    has_catch_all: bool,
) -> TokenStream2 {
    if primitive_of(width).is_none() {
        return quote!(); // sub-byte width: nest it in a #[bitfield]
    }
    let bnb = crate::bnb_path();
    let bits_path = quote!(#bnb::__private::Bits);
    let name_str = crate::printed(name);

    // Enum -> primitive: total. `from_bits` performs the (lossless) down-cast,
    // keeping `as` out of the expanded call site.
    let into_prim = quote! {
        impl ::core::convert::From<#name> for #width {
            #[inline]
            fn from(value: #name) -> Self {
                <#width as #bits_path>::from_bits(<#name as #bits_path>::into_bits(value))
            }
        }
    };

    // primitive -> Enum: infallible `From` iff a catch-all can absorb unknowns,
    // else a checked `TryFrom`.
    let from_prim = if has_catch_all {
        quote! {
            impl ::core::convert::From<#width> for #name {
                #[inline]
                fn from(value: #width) -> Self {
                    <#name as #bits_path>::from_bits(u128::from(value))
                }
            }
        }
    } else {
        // The same limb match as `from_bits`: a `u128` match here was miscompiled too.
        let found = from_bits_match(
            name,
            unit,
            &quote!(return ::core::result::Result::Err(
                #bnb::__private::UnknownDiscriminant::new(__bnb_masked, #name_str)
            )),
        );
        quote! {
            impl ::core::convert::TryFrom<#width> for #name {
                type Error = #bnb::__private::UnknownDiscriminant;
                #[inline]
                // An enum with no unit variant has only the rejecting arm.
                #[allow(unreachable_code)]
                fn try_from(value: #width) -> ::core::result::Result<Self, Self::Error> {
                    let raw = u128::from(value);
                    ::core::result::Result::Ok({ #found })
                }
            }
        }
    };

    quote! {
        #into_prim
        #from_prim
    }
}

/// The bit width of a `#[bit_enum(W)]` width type, if it is a `uN` (the `u1`..`u127`
/// aliases or the `u8`/`u16`/`u32`/`u64`/`u128` primitives). Used only to decide
/// whether the unit variants cover the whole domain.
fn width_bits(ty: &Type) -> Option<u32> {
    if let Type::Path(p) = crate::ungroup(ty) {
        if let Some(seg) = p.path.segments.last() {
            if let Some(rest) = seg.ident.to_string().strip_prefix('u') {
                if let Ok(n) = rest.parse::<u32>() {
                    if (1..=128).contains(&n) {
                        return Some(n);
                    }
                }
            }
        }
    }
    None
}

/// Returns the primitive name if `ty` is `u8`/`u16`/`u32`/`u64`/`u128`.
fn primitive_of(ty: &Type) -> Option<&'static str> {
    if let Type::Path(p) = crate::ungroup(ty) {
        if let Some(seg) = p.path.segments.last() {
            return match seg.ident.to_string().as_str() {
                "u8" => Some("u8"),
                "u16" => Some("u16"),
                "u32" => Some("u32"),
                "u64" => Some("u64"),
                "u128" => Some("u128"),
                _ => None,
            };
        }
    }
    None
}

fn parse_discriminant(expr: &syn::Expr) -> syn::Result<u128> {
    if let syn::Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Int(i),
        ..
    }) = expr
    {
        i.base10_parse::<u128>()
    } else {
        Err(syn::Error::new_spanned(
            expr,
            "BitEnum discriminants must be integer literals",
        ))
    }
}
