//! Expansion of the `#[bitflags]` attribute macro: a named set of single-bit
//! flags over one backing integer, with set algebra.
//!
//! Each `bool` field is one flag, auto-assigned a bit by declaration order
//! (LSB-first: the first field is `1 << 0`), or pinned with `#[flag(N)]`.
//! Generates the flag consts, set operators, membership/iteration, per-flag bool
//! accessors, and `Bits`/`Bitfield` impls so a flag set nests in a
//! `#[bitfield]` and serializes.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::{Attribute, Ident, ItemStruct, LitInt, Token, Type, parse_macro_input};

/// Storage and serialization options parsed from the bitflags attribute.
struct Args {
    /// Integer type holding the flag mask.
    backing: Ident,

    /// Use big-endian byte order when serializing the backing integer.
    big: bool,
}

impl Parse for Args {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let backing: Ident = input.parse()?;
        let mut big = true;
        while input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
            if input.is_empty() {
                break;
            }
            let key: Ident = input.parse()?;
            input.parse::<Token![=]>()?;
            let val: Ident = input.parse()?;
            match (key.to_string().as_str(), val.to_string().as_str()) {
                ("bytes", "big") => big = true,
                ("bytes", "little") => big = false,
                _ => {
                    return Err(syn::Error::new_spanned(
                        &key,
                        "expected `bytes = big|little`",
                    ));
                }
            }
        }
        Ok(Args { backing, big })
    }
}

/// One named bit and the attributes retained during expansion.
struct Flag {
    /// Field name used for the generated flag accessors.
    ident: Ident,

    /// Const name (upper-cased field name): `fin` -> `FIN`.
    konst: Ident,

    /// Bit position.
    bit: u32,

    /// Field attributes forwarded to the generated flag constant.
    forward: Vec<Attribute>,
}

pub(crate) fn expand(attr: TokenStream, item: TokenStream) -> TokenStream {
    let args = parse_macro_input!(attr as Args);
    let item = parse_macro_input!(item as ItemStruct);
    match expand_inner(&args, &item) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

// Keep the generated flag operations beside the shared backing representation.
#[allow(clippy::too_many_lines)]
fn expand_inner(args: &Args, item: &ItemStruct) -> syn::Result<TokenStream2> {
    let bnb = crate::bnb_path();
    crate::check_packed_generics(&item.generics)?;
    let name = &item.ident;
    let vis = &item.vis;
    let backing = &args.backing;
    let backing_bits = u32::try_from(crate::backing_byte_count(backing)?)
        .expect("backing primitive has at most 16 bytes")
        * 8;
    let outer: Vec<&Attribute> = item.attrs.iter().collect();

    let flags = collect_flags(item, backing_bits)?;
    reject_name_collisions(&flags)?;

    let with_idents: Vec<Ident> = flags
        .iter()
        .map(|f| format_ident!("with_{}", f.ident))
        .collect();
    let set_idents: Vec<Ident> = flags
        .iter()
        .map(|f| format_ident!("set_{}", f.ident))
        .collect();
    let consts: Vec<&Ident> = flags.iter().map(|f| &f.konst).collect();
    let getters: Vec<&Ident> = flags.iter().map(|f| &f.ident).collect();
    let bits: Vec<u32> = flags.iter().map(|f| f.bit).collect();
    let forwards: Vec<&Vec<Attribute>> = flags.iter().map(|f| &f.forward).collect();

    let byte_order_variant = if args.big {
        quote!(Big)
    } else {
        quote!(Little)
    };

    let leaf_codec = crate::bits_leaf_codec_impl(name, &bnb);

    // Layout guarantee, as for `#[bitfield]`: one native integer, so
    // `repr(transparent)` is the honest claim; a user-supplied `#[repr(...)]` wins.
    let repr_attr = if outer.iter().any(|a| a.path().is_ident("repr")) {
        quote!()
    } else {
        quote!(#[repr(transparent)])
    };

    Ok(quote! {
        #(#outer)*
        #repr_attr
        #vis struct #name {
            /// Raw flag mask, including any retained unknown bits.
            value: #backing,
        }

        impl #name {
            #(
                #(#forwards)*
                #[doc = concat!("The `", stringify!(#getters), "` flag (bit ", stringify!(#bits), ").")]
                #vis const #consts: Self = Self { value: (1 as #backing) << #bits };
            )*

            /// The empty set (no flags).
            #vis const fn empty() -> Self { Self { value: 0 } }

            /// All defined flags combined.
            #vis const fn all() -> Self { Self { value: (0 as #backing) #( | ((1 as #backing) << #bits) )* } }

            /// The raw backing integer.
            #vis const fn bits(self) -> #backing { self.value }

            /// From raw bits, **retaining** any unknown (undefined) bits.
            #vis const fn from_bits(value: #backing) -> Self { Self { value } }

            /// From raw bits, dropping any undefined bits.
            #vis const fn from_bits_truncate(value: #backing) -> Self {
                Self { value: value & Self::all().value }
            }

            // Const-dispatch seam (see `Bits`): the `Bits::from_bits`/`into_bits`
            // contract as inherent `const fn`s (unknown bits retained, like the
            // trait), so a flag set works as a field of a `#[bitfield]` whose
            // accessors are `const`. The trait impl delegates here. Distinct from
            // the public `from_bits`, which takes the backing type.
            #[doc(hidden)]
            #[inline]
            #vis const fn __bnb_from_bits(raw: u128) -> Self {
                Self { value: raw as #backing }
            }

            #[doc(hidden)]
            #[inline]
            #vis const fn __bnb_into_bits(self) -> u128 {
                self.value as u128
            }

            /// Whether every flag in `other` is set in `self`.
            #vis const fn contains(&self, other: Self) -> bool {
                (self.value & other.value) == other.value
            }

            /// Whether `self` and `other` share any flag.
            #vis const fn intersects(&self, other: Self) -> bool {
                (self.value & other.value) != 0
            }

            /// Whether no flags are set.
            #vis const fn is_empty(&self) -> bool { self.value == 0 }

            /// Adds the flags in `other`.
            #vis const fn insert(&mut self, other: Self) { self.value |= other.value; }
            /// Removes the flags in `other`.
            #vis const fn remove(&mut self, other: Self) { self.value &= !other.value; }
            /// Flips the flags in `other`.
            #vis const fn toggle(&mut self, other: Self) { self.value ^= other.value; }
            /// Inserts or removes `flag` according to `value`.
            #vis const fn set(&mut self, flag: Self, value: bool) {
                if value { self.insert(flag) } else { self.remove(flag) }
            }

            /// Const set union (for building combination consts).
            #vis const fn union(self, other: Self) -> Self { Self { value: self.value | other.value } }
            /// Const set intersection.
            #vis const fn intersection(self, other: Self) -> Self { Self { value: self.value & other.value } }
            /// Const set difference (`self` without `other`).
            #vis const fn difference(self, other: Self) -> Self { Self { value: self.value & !other.value } }
            /// Const complement within the defined flags.
            #vis const fn complement(self) -> Self { Self { value: !self.value & Self::all().value } }

            #(
                #[doc = concat!("Whether the `", stringify!(#getters), "` flag is set.")]
                #vis const fn #getters(&self) -> bool { self.contains(Self::#consts) }

                #[doc = concat!("Returns a copy with `", stringify!(#getters), "` set to `value`.")]
                #vis const fn #with_idents(mut self, value: bool) -> Self {
                    self.set(Self::#consts, value);
                    self
                }

                #[doc = concat!("Sets `", stringify!(#getters), "` to `value` in place.")]
                #vis const fn #set_idents(&mut self, value: bool) { self.set(Self::#consts, value); }
            )*

            /// The list of every defined single-bit flag (used by `iter`).
            const __ALL_FLAGS: &'static [Self] = &[ #( Self::#consts ),* ];

            /// Visits set flags in declaration order, once per name including aliases.
            #vis fn iter(&self) -> impl Iterator<Item = Self> + '_ {
                let value = self.value;
                Self::__ALL_FLAGS.iter().copied().filter(move |f| (value & f.value) != 0)
            }
        }

        impl ::core::ops::BitOr for #name {
            type Output = Self;
            fn bitor(self, rhs: Self) -> Self { self.union(rhs) }
        }
        impl ::core::ops::BitAnd for #name {
            type Output = Self;
            fn bitand(self, rhs: Self) -> Self { self.intersection(rhs) }
        }
        impl ::core::ops::BitXor for #name {
            type Output = Self;
            fn bitxor(self, rhs: Self) -> Self { Self { value: self.value ^ rhs.value } }
        }
        impl ::core::ops::Sub for #name {
            type Output = Self;
            fn sub(self, rhs: Self) -> Self { self.difference(rhs) }
        }
        impl ::core::ops::Not for #name {
            type Output = Self;
            fn not(self) -> Self { self.complement() }
        }
        impl ::core::ops::BitOrAssign for #name {
            fn bitor_assign(&mut self, rhs: Self) { self.value |= rhs.value; }
        }
        impl ::core::ops::BitAndAssign for #name {
            fn bitand_assign(&mut self, rhs: Self) { self.value &= rhs.value; }
        }
        impl ::core::ops::BitXorAssign for #name {
            fn bitxor_assign(&mut self, rhs: Self) { self.value ^= rhs.value; }
        }
        impl ::core::ops::SubAssign for #name {
            fn sub_assign(&mut self, rhs: Self) { self.value &= !rhs.value; }
        }

        impl #bnb::__private::Bits for #name {
            const BITS: u32 = <#backing>::BITS;
            // Read and written in its declared order wherever it is nested (see `Bits`).
            const __BNB_BYTE_ORDER: ::core::option::Option<#bnb::__private::ByteOrder> =
                ::core::option::Option::Some(#bnb::__private::ByteOrder::#byte_order_variant);
            #[inline]
            fn into_bits(self) -> u128 { self.__bnb_into_bits() }
            #[inline]
            fn from_bits(raw: u128) -> Self { Self::__bnb_from_bits(raw) }
        }

        impl #bnb::__private::Bitfield for #name {
            type Backing = #backing;
            const WIDTH: u32 = <#backing>::BITS;
            const BYTE_ORDER: #bnb::__private::ByteOrder = #bnb::__private::ByteOrder::#byte_order_variant;
            // Flag sets are inherently LSB-indexed (flag n = 1 << n).
            const BIT_ORDER: #bnb::__private::BitOrder = #bnb::__private::BitOrder::Lsb;
            #[inline]
            fn to_raw(self) -> #backing { self.value }
            #[inline]
            fn from_raw(raw: #backing) -> Self { Self { value: raw } }
        }
        #leaf_codec
    })
}

/// The inherent names `#[bitflags]` generates on every type (listed in the macro's rustdoc,
/// "Reserved names").
const RESERVED: &[&str] = &[
    "__ALL_FLAGS",
    "empty",
    "all",
    "bits",
    "from_bits",
    "from_bits_truncate",
    "__bnb_from_bits",
    "__bnb_into_bits",
    "contains",
    "intersects",
    "is_empty",
    "insert",
    "remove",
    "toggle",
    "set",
    "union",
    "intersection",
    "difference",
    "complement",
    "iter",
];

/// Errors at a flag whose constant, getter or `with_`/`set_` mutator would reuse a name the
/// macro already generates: a reserved one, or another flag's.
fn reject_name_collisions(flags: &[Flag]) -> syn::Result<()> {
    let mut names = crate::GeneratedNames::new(RESERVED, "generated by `#[bitflags]` itself");
    for f in flags {
        let name = f.ident.unraw().to_string();
        names.claim(&f.ident, &f.konst.to_string(), "the flag constant")?;
        names.claim(&f.ident, &name, "the getter")?;
        names.claim(&f.ident, &format!("with_{name}"), "the `with_` setter")?;
        names.claim(&f.ident, &format!("set_{name}"), "the `set_` mutator")?;
    }
    Ok(())
}

fn collect_flags(item: &ItemStruct, backing_bits: u32) -> syn::Result<Vec<Flag>> {
    let syn::Fields::Named(named) = &item.fields else {
        return Err(syn::Error::new_spanned(
            &item.ident,
            "#[bitflags] requires named `bool` fields",
        ));
    };
    let mut next_bit: u32 = 0;
    let mut flags = Vec::new();
    for f in &named.named {
        let ident = f.ident.clone().expect("named field");
        if !is_bool(&f.ty) {
            return Err(syn::Error::new_spanned(
                &f.ty,
                "each #[bitflags] field must be `bool` (one flag per bit)",
            ));
        }
        let mut explicit: Option<u32> = None;
        let mut forward = Vec::new();
        for attr in &f.attrs {
            if attr.path().is_ident("flag") {
                let lit: LitInt = attr.parse_args()?;
                explicit = Some(lit.base10_parse()?);
            } else {
                forward.push(attr.clone());
            }
        }
        let bit = explicit.unwrap_or(next_bit);
        if bit >= backing_bits {
            return Err(syn::Error::new_spanned(
                &ident,
                format!(
                    "flag `{ident}` uses bit {bit}, out of range for a {backing_bits}-bit backing \
                     (valid bits are 0..{backing_bits})"
                ),
            ));
        }
        next_bit = bit + 1;
        // The const is named from the unprefixed field name: upper-casing a raw identifier's
        // text (`r#type` -> `R#TYPE`) is not an identifier, and `Ident::new` panics on it.
        let konst = Ident::new(
            &ident.unraw().to_string().to_ascii_uppercase(),
            ident.span(),
        );
        flags.push(Flag {
            ident,
            konst,
            bit,
            forward,
        });
    }
    Ok(flags)
}

/// Whether a flag field's type is `bool` (also through a `macro_rules!` type fragment).
fn is_bool(ty: &Type) -> bool {
    crate::is_bare_ident(ty, "bool")
}
