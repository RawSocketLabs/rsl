//! The decode generator: one field's read statement, and `gen_decode` (the `BitDecode` impl
//! or `decode_with`, plus the entry points) over a field list.

use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{FieldsNamed, Ident};

use super::entry_points::{DECODE_ALL_DOC, DECODE_ITER_DOC, DecodeEntryPoints, PEEK_DOC};
use super::layout::layout_token;
use super::options::BitStreamAttrs;
use super::positioning::pad_read_tokens;
use super::width::{alignment_guard, br_indeterminate, field_width, fixed_len};
use crate::bitstream::ctx::{ctx_literal, ctx_struct_ident, ctx_struct_ty};
use crate::bitstream::field::{FieldBr, byte_array_len, option_elem, parse_field_br, vec_elem};

/// The error for a `count` expression that no `usize` holds: the count is not known, so it
/// reports the most a `usize` could be.
fn count_not_a_usize() -> TokenStream2 {
    let bnb = crate::bnb_path();
    quote!(#bnb::__private::BitError::count_out_of_range(
        usize::MAX,
        usize::BITS,
        __bnb_at,
    ))
}

/// Checked host-size operands shared by generated counts and absolute pointers: `expr` as
/// a `usize`, or the error `on_overflow` builds from the cursor's bit position (bound as
/// `__bnb_at`).
fn checked_usize(expr: &syn::Expr, field: &Ident, on_overflow: &TokenStream2) -> TokenStream2 {
    let bnb = crate::bnb_path();
    let field_str = crate::printed(field);
    quote! {
        ::core::convert::TryInto::<usize>::try_into(#expr).map_err(|_| {
            let __bnb_at = #bnb::__private::Source::bit_pos(__bnb_r);
            #bnb::__private::BitError::in_field(#on_overflow, #field_str)
        })?
    }
}

/// A block-local count binding that cannot shadow a caller's field.
fn count_binding() -> Ident {
    Ident::new("__bnb_count", proc_macro2::Span::mixed_site())
}

/// The decode statement for one field — a `let #id = …;` binding, wrapped with any
/// `pad_*`/`align_*` positioning. A later `count` can name an earlier field.
pub(in crate::bitstream) fn field_read_stmt(
    f: &syn::Field,
    br: &FieldBr,
) -> syn::Result<TokenStream2> {
    let bnb = crate::bnb_path();
    let pre = pad_read_tokens(br.align_before, br.pad_before.as_ref());
    let post = pad_read_tokens(br.align_after, br.pad_after.as_ref());
    // `seek = <bits>`: jump to an absolute bit offset before the read (following a
    // pointer). Read-side only; emitted inside the `restore_position` wrap so the saved
    // offset is the *pre-seek* one (read at the offset, then return).
    let seek = br.seek.as_ref().map(|expr| {
        let id = f.ident.as_ref().expect("named field");
        // An offset no `usize` holds is a position no source has.
        let offset = checked_usize(
            expr,
            id,
            &quote!(#bnb::__private::BitError::new(
                #bnb::__private::ErrorKind::PositionOverflow,
                __bnb_at,
            )),
        );
        let target = Ident::new("__bnb_seek", proc_macro2::Span::mixed_site());
        quote! {
            let #target = #offset;
            #bnb::__private::Source::seek_to_bit(__bnb_r, #target)?;
        }
    });
    let mut core = field_read_core(f, br)?;
    // `dbg`: trace the field's start offset and decoded value (the field must be
    // `Debug`). Captured after any `seek`, so the offset is where the bits actually came
    // from. TRACE level under target `bnb::dbg` — enable with `RUST_LOG=bnb::dbg=trace`.
    if br.dbg {
        let id = f.ident.as_ref().expect("named field");
        let id_str = crate::printed(id);
        let debug_position = Ident::new("__bnb_dbg_at", proc_macro2::Span::mixed_site());
        core = quote! {
            let #debug_position = #bnb::__private::Source::bit_pos(__bnb_r);
            #core
            #bnb::__private::tracing::trace!(
                target: "bnb::dbg",
                field = #id_str,
                at_bit = #debug_position,
                value = ?#id,
            );
        };
    }
    // `assert(...)`: decode-time guards, run in order after the value is bound (and
    // after any `map`, so they see the *mapped* value). Read-only — encode is untouched.
    if !br.asserts.is_empty() {
        let id = f.ident.as_ref().expect("named field");
        let id_str = crate::printed(id);
        let checks = br.asserts.iter().map(|(cond, msg)| {
            // A plain literal is borrowed; only a message that interpolates is formatted.
            let msg_ts = if let Some(args) = msg {
                quote!(#bnb::__private::assert_message(::core::format_args!(#args)))
            } else {
                quote!(#bnb::__private::Cow::Borrowed(::core::concat!(
                    "`",
                    ::core::stringify!(#cond),
                    "`"
                )))
            };
            quote! {
                if !(#cond) {
                    return ::core::result::Result::Err(
                        #bnb::__private::BitError::assert_failed(
                            #msg_ts,
                            #bnb::__private::Source::bit_pos(__bnb_r),
                        )
                        .in_field(#id_str),
                    );
                }
            }
        });
        core = quote!(#core #(#checks)*);
    }
    // Ordinary counts precede element padding and seeks, as in the original
    // temp + count expansion. A peek reads the count inside the rewind.
    let prefix = br.count_prefix.as_ref().map(|ty| {
        let field = crate::printed(f.ident.as_ref().expect("named field"));
        let count = count_binding();
        quote! {
            let #count = <#ty as #bnb::__private::CountPrefix>::to_count(
                <#ty as #bnb::__private::BitDecode>::bit_decode(__bnb_r)
                    .map_err(|e| e.in_field(#field))?
            );
        }
    });
    if br.restore_position {
        let position = Ident::new("__bnb_pos", proc_macro2::Span::mixed_site());
        Ok(quote! {
            #pre
            let #position = #bnb::__private::Source::bit_pos(__bnb_r);
            #seek #prefix #core
            #bnb::__private::Source::seek_to_bit(__bnb_r, #position)?;
            #post
        })
    } else {
        Ok(quote!(#prefix #pre #seek #core #post))
    }
}

/// Decode a byte-delimited region or a counted sequence of elements.
fn read_collection(f: &syn::Field, br: &FieldBr, elem: &syn::Type) -> syn::Result<TokenStream2> {
    let bnb = crate::bnb_path();
    let id = f.ident.as_ref().expect("named field");
    let id_str = crate::printed(id);
    let ty = &f.ty;
    if let Some(prefix) = &br.size_prefix {
        return Ok(
            quote!(let #id: #ty = #bnb::codecs::prefixed::read_list::<_, #prefix, _>(__bnb_r)
            .map_err(|e| e.in_field(#id_str))?;),
        );
    }
    let checked_count = if br.count_prefix.is_some() {
        let count = count_binding();
        quote!(#count)
    } else {
        let count = br.count.as_ref().ok_or_else(|| {
            syn::Error::new_spanned(f, "a `Vec<_>` field needs `#[br(count = <expr>)]`")
        })?;
        checked_usize(count, id, &count_not_a_usize())
    };
    let Some(names) = &br.ctx else {
        return Ok(quote! {
            let #id = {
                let __bnb_n = #checked_count;
                <#elem as #bnb::__private::BitDecode>::decode_vec(__bnb_r, __bnb_n)
                    .map_err(|e| e.in_field(#id_str))?
            };
        });
    };
    // The caller's context can use any of the loop's internal names.
    let count = Ident::new("__bnb_n", proc_macro2::Span::mixed_site());
    let values = Ident::new("__bnb_v", proc_macro2::Span::mixed_site());
    let start = Ident::new("__bnb_start", proc_macro2::Span::mixed_site());
    // Read one element into `__bnb_e`, pinning its type so inference can't drift.
    let lit = ctx_literal(&ctx_struct_ty(elem)?, names, None);
    let read_elem = quote! {
        let __bnb_e = <#elem as #bnb::DecodeWith<_>>::decode_with(__bnb_r, #lit)
            .map_err(|e| e.in_field(#id_str))?;
    };
    // No untrusted pre-allocation: `count` is attacker-controlled, so grow the
    // Vec by pushing. Require progress: zero-width/custom codecs need not consume input.
    Ok(quote! {
        let #id = {
            let #count = #checked_count;
            // One level deeper for the depth budget; the closure returns this loop's errors.
            #bnb::__private::nested_vec(__bnb_r, #count, |__bnb_r| {
                    let mut #values: #bnb::__private::Vec<#elem> = #bnb::__private::Vec::new();
                    for _ in 0..#count {
                        let #start = #bnb::__private::Source::bit_pos(__bnb_r);
                        #read_elem
                        if #bnb::__private::Source::bit_pos(__bnb_r) <= #start {
                            return ::core::result::Result::Err(#bnb::__private::BitError::new(
                                #bnb::__private::ErrorKind::NoProgress, #start,
                            ).in_field(#id_str));
                        }
                        #values.push(__bnb_e);
                    }
                    ::core::result::Result::Ok(#values)
                })
                .map_err(|e| e.in_field(#id_str))?
        };
    })
}

/// The core decode statement (without positioning).
fn field_read_core(f: &syn::Field, br: &FieldBr) -> syn::Result<TokenStream2> {
    let bnb = crate::bnb_path();
    let id = f.ident.as_ref().expect("named field");
    let id_str = crate::printed(id);
    let ty = &f.ty;
    // A `#[reserved]` field reads as a normal stored leaf here (so the actual wire bits
    // are observable and retained — decode is always verbatim).
    // `ignore`: in-memory only — `Default::default()` on read, no input consumed.
    if br.ignore {
        return Ok(quote!(let #id = ::core::default::Default::default();));
    }
    // `calc`: the read-side dual of `#[bw(calc)]` — bind `expr` (over earlier fields,
    // as locals) with no wire read. Pinned to the declared type so inference can't drift.
    if let Some(calc) = &br.br_calc {
        return Ok(quote!(let #id: #ty = #calc;));
    }
    // `if(<cond>)`: a conditional `Option<T>`. `cond` is over earlier fields (as
    // locals). `Some(read)` when it holds, else `None` (consuming nothing).
    if let Some(cond) = &br.cond {
        let inner = option_elem(f).ok_or_else(|| {
            syn::Error::new_spanned(f, "`#[br(if(...))]` requires an `Option<_>` field")
        })?;
        // Uniform field codec: a leaf (`uN`/bitfield/enum) and a nested message both decode
        // via `BitDecode` (leaves carry the impl now), so no `#[nested]` marker is needed.
        let read_inner = quote!(<#inner as #bnb::__private::BitDecode>::bit_decode(__bnb_r)
            .map_err(|e| e.in_field(#id_str))?);
        return Ok(quote! {
            let #id = if (#cond) {
                ::core::option::Option::Some(#read_inner)
            } else {
                ::core::option::Option::None
            };
        });
    }
    // `map`/`try_map`: read the wire value (`f`'s argument type) and transform it to
    // the field type, pinned to the field's declared type.
    if let Some(map) = &br.map {
        return Ok(
            quote!(let #id: #ty = #bnb::__private::read_mapped(__bnb_r, #map)
            .map_err(|e| e.in_field(#id_str))?;),
        );
    }
    if let Some(try_map) = &br.try_map {
        return Ok(
            quote!(let #id: #ty = #bnb::__private::read_try_mapped(__bnb_r, #try_map)
            .map_err(|e| e.in_field(#id_str))?;),
        );
    }
    // `parse_with`: the escape hatch — a custom `f(r) -> Result<T, BitError>`.
    if let Some(f) = &br.parse_with {
        return Ok(quote!(let #id: #ty = (#f)(__bnb_r)
            .map_err(|e| e.in_field(#id_str))?;));
    }
    if let Some(elem) = vec_elem(f) {
        read_collection(f, br, elem)
    } else {
        if br.count.is_some() {
            return Err(syn::Error::new_spanned(
                f,
                "`#[br(count = …)]` applies only to a `Vec<_>` field",
            ));
        }
        if let Some(names) = &br.ctx {
            let lit = ctx_literal(&ctx_struct_ty(ty)?, names, None);
            Ok(
                quote!(let #id = <#ty as #bnb::DecodeWith<_>>::decode_with(__bnb_r, #lit)
                .map_err(|e| e.in_field(#id_str))?;),
            )
        } else if byte_array_len(f).is_some() {
            Ok(quote!(let #id = #bnb::__private::read_byte_array(__bnb_r)
                .map_err(|e| e.in_field(#id_str))?;))
        } else {
            // Uniform codec: a leaf or a nested message both decode via `BitDecode`.
            // (`bit_decode` returns `#ty`, so a `temp` field's type is pinned without an
            // explicit annotation.)
            Ok(
                quote!(let #id = <#ty as #bnb::__private::BitDecode>::bit_decode(__bnb_r)
                .map_err(|e| e.in_field(#id_str))?;),
            )
        }
    }
}

/// Generates the decode side (`BitDecode` + entry points, or `decode_with` for a
/// `ctx` type) from a name + field list + parsed options. Shared by the
/// `#[derive(BitDecode)]` path and by `#[bin]` (which can pass `temp` fields not
/// present in the emitted struct).
#[allow(clippy::too_many_lines)] // Keep generated decode methods and their shared context together.
pub(in crate::bitstream) fn gen_decode(
    name: &Ident,
    fields: &FieldsNamed,
    attrs: &BitStreamAttrs,
) -> syn::Result<TokenStream2> {
    let bnb = crate::bnb_path();
    // Parse each field's `#[br]`/`#[bw]` directives once, up front (propagating any
    // parse error immediately), then drive every decision off the parsed list — no
    // re-parsing per predicate.
    let brs: Vec<FieldBr> = fields
        .named
        .iter()
        .map(parse_field_br)
        .collect::<syn::Result<Vec<_>>>()?;
    // A `ctx`/`if`/map/positioning field anywhere makes widths/alignment
    // indeterminable: exempt from the guard and never `FixedBitLen`.
    let indeterminate = !attrs.ctx.is_empty() || brs.iter().any(br_indeterminate);
    let guard = alignment_guard(
        fields,
        attrs.allow_byte_aligned || indeterminate,
        attrs.magic.as_ref(),
    );
    let layout = layout_token(attrs);
    // `magic`: a leading constant read and verified before the fields. Its width
    // (inferred from the value's type) joins `BIT_LEN`.
    let (magic_read, magic_bits) = match &attrs.magic {
        Some(m) => (
            quote! {
                #bnb::__private::verify_magic(__bnb_r, #m).map_err(|e| e.in_field("magic"))?;
            },
            quote!(#bnb::__private::bits_of(&#m) +),
        ),
        None => (quote!(), quote!()),
    };

    // Read each field into a same-named local (declaration order), so a later
    // `count`/`ctx` directive can reference an earlier field; then build `Self`
    // from the **stored** fields only (`#[br(temp)]` reads into a local but is not
    // a struct field).
    let ids: Vec<&Ident> = fields
        .named
        .iter()
        .zip(&brs)
        .filter(|(_, br)| !br.temp)
        .map(|(f, _)| f.ident.as_ref().expect("named field"))
        .collect();
    let read_stmts = fields
        .named
        .iter()
        .zip(&brs)
        .map(|(f, br)| field_read_stmt(f, br))
        .collect::<syn::Result<Vec<_>>>()?;

    // A `ctx(...)`-declaring message takes context it can't get from the plain
    // `BitDecode` trait, so it gets inherent `decode_with`/`decode_with_exact`
    // (binding the ctx params as locals) instead — no `BitDecode`/`FixedBitLen`.
    if !attrs.ctx.is_empty() {
        let ctx_name = ctx_struct_ident(name);
        let ctx_binds = attrs
            .ctx
            .iter()
            .map(|(n, _)| quote!(let #n = __bnb_ctx.#n;));
        return Ok(quote! {
            #guard
            impl #name {
                #[doc = "Decode from a bit source, given the context this type declares via `ctx(...)`."]
                #[allow(unused_variables)] // a ctx param may be used on only one side
                pub fn decode_with<__BnbS: #bnb::__private::Source>(
                    __bnb_r: &mut __BnbS,
                    __bnb_ctx: #ctx_name,
                ) -> ::core::result::Result<Self, #bnb::__private::BitError> {
                    #(#ctx_binds)*
                    #magic_read
                    #(#read_stmts)*
                    ::core::result::Result::Ok(Self { #(#ids),* })
                }
                #[doc = "Decode from bytes with context, requiring every whole byte consumed."]
                pub fn decode_with_exact(
                    bytes: &[u8],
                    __bnb_ctx: #ctx_name,
                ) -> ::core::result::Result<Self, #bnb::__private::BitError> {
                    #bnb::__private::decode_exact_with(bytes, #layout, |__bnb_r| Self::decode_with(__bnb_r, __bnb_ctx))
                }
            }
            // ctx Layer 2: the polymorphic companion, so generic combinators can take
            // this type via `T: DecodeWith<#ctx_name>`.
            impl #bnb::DecodeWith<#ctx_name> for #name {
                fn decode_with<__BnbS: #bnb::__private::Source>(
                    __bnb_r: &mut __BnbS,
                    args: #ctx_name,
                ) -> ::core::result::Result<Self, #bnb::__private::BitError> {
                    <#name>::decode_with(__bnb_r, args)
                }
            }
        });
    }

    // A fixed-length message first tries to decode from a window of its whole length,
    // with one availability check: the same field reads, against a slice reader of
    // constant length, so their bounds checks fold. Anything that goes wrong there is
    // discarded and the field-by-field body below runs, so errors are unchanged and
    // `FixedBitLen` only sizes the window. A `dbg` field would be traced twice, and at
    // an offset inside the window: such a message reports itself unknown below, which
    // keeps it out of its own window (the attempt is guarded by that constant) and out
    // of any parent's. `no_window` drops only the attempt: a type that mostly arrives in
    // pieces pays for it on every short read, and inside a parent's window it reads from
    // the window like any other field.
    let traced = brs.iter().any(|br| br.dbg);
    let whole = if !attrs.no_window && fixed_len(fields, &brs, attrs) {
        let bytes =
            quote!({ (<#name as #bnb::__private::FixedBitLen>::BIT_LEN as usize).div_ceil(8) });
        // The fields' reads against the window, and the cursor settled afterwards. The
        // window hands back the fields as a tuple and `Self` is built once, from them: a
        // message may have its own `Drop`, which forbids taking it apart, and a value
        // built in the window and then moved rests in a `Result` it is reloaded from.
        let attempt = quote! {
            let __bnb_whole = (|__bnb_r: &mut #bnb::__private::BitReader<'_>| {
                #magic_read
                #(#read_stmts)*
                ::core::result::Result::<_, #bnb::__private::BitError>::Ok((#(#ids,)*))
            })(&mut __bnb_window);
            // By path: a trait of the user's may give every type a `bit_pos` of its own.
            let __bnb_used = #bnb::__private::Source::bit_pos(&__bnb_window);
            if let ::core::result::Result::Ok((#(#ids,)*)) = __bnb_whole {
                if __bnb_used != #bytes * 8 {
                    #bnb::__private::Source::seek_to_bit(__bnb_r, __bnb_start + __bnb_used)?;
                }
                return ::core::result::Result::Ok(Self { #(#ids),* });
            }
            #bnb::__private::Source::seek_to_bit(__bnb_r, __bnb_start)?;
        };
        // The rule is a constant, so a message it leaves out compiles to the field-by-
        // field body alone. Nested `if`s: generated code must build on the MSRV.
        quote! {
            if <#name as #bnb::__private::FixedBitLen>::__BNB_WINDOW
                == #bnb::__private::WINDOW_WHOLE
            {
                let __bnb_start = #bnb::__private::Source::bit_pos(__bnb_r);
                if let ::core::option::Option::Some(mut __bnb_window) =
                    #bnb::__private::fixed_window::<_, #bytes>(__bnb_r)
                {
                    #attempt
                }
            }
        }
    } else {
        quote!()
    };

    // A message with a `count`-driven `Vec` (or a `ctx`/`if` field) is variable-
    // length; only a fixed one also implements `FixedBitLen`, which sizes it as a field
    // of another message and says whether it suits a window.
    let fixed_bit_len = if fixed_len(fields, &brs, attrs) {
        let widths = fields.named.iter().map(field_width);
        // Each field's width and how it reads, in order, for the rule that says whether
        // this message suits a window. A field that takes no input is left out.
        let magic_kind = attrs
            .magic
            .as_ref()
            .map(|m| quote!((#bnb::__private::bits_of(&#m), #bnb::__private::WINDOW_LEAF),));
        let kinds = fields
            .named
            .iter()
            .zip(&brs)
            .filter(|(_, br)| !br.ignore && br.br_calc.is_none())
            .map(|(f, _)| {
                let width = field_width(f);
                if byte_array_len(f).is_some() {
                    return quote!((#width, #bnb::__private::WINDOW_LEAF));
                }
                let ty = &f.ty;
                quote!((#width, <#ty as #bnb::__private::FixedBitLen>::__BNB_WINDOW))
            });
        let window = (!traced).then(|| {
            quote! {
                const __BNB_WINDOW: u8 =
                    #bnb::__private::window_kind(&[#magic_kind #(#kinds),*]);
            }
        });
        quote! {
            impl #bnb::__private::FixedBitLen for #name {
                const BIT_LEN: u32 = #magic_bits 0 #(+ #widths)*;
                #window
            }
        }
    } else {
        quote!()
    };

    // `restore_position` seeks, so the explicit-source entry point requires a
    // [`SeekSource`]; a forward-only stream is then a compile error. Without a seek,
    // any forward `Source` (including a streaming reader) works. The slice entry
    // points (`decode`/`peek`/`decode_exact`) always go through a seekable
    // `BitReader`, so they are unaffected.
    let seeks = brs
        .iter()
        .any(|br| br.restore_position || br.seek.is_some());
    let from_bound = if seeks {
        quote!(#bnb::__private::SeekSource)
    } else {
        quote!(#bnb::__private::Source)
    };
    let from_doc = if seeks {
        "Decode one message from a **seekable** bit cursor (a `BitReader`, `BufSource`, `BitBuf`, \
         …), advancing it. This message uses a seeking directive (`restore_position`/`seek`), so a \
         forward-only stream is rejected at compile time. The byte/bit order is the cursor's — \
         build it with the message's layout, or use `decode_exact`/`decode_all`, which bake it in."
    } else {
        "Decode one message from a bit cursor (a `BitReader`, `BufSource`, `BitBuf`, a streaming \
         reader, …), advancing it. The byte/bit order is the cursor's, not the message's — for a \
         non-default (`little`/`lsb`) order build the cursor with the message's layout (e.g. \
         `BitReader::with_layout`), or use `decode_exact`/`decode_all`, which bake it in."
    };

    // There is no canonical *decode*: `decode_*` is always verbatim (it retains the wire
    // bits of reserved fields — dual-use). Canonicalization is an encode-side concern
    // (`to_canonical_bytes`) or an explicit in-memory helper.
    let entry_points = DecodeEntryPoints {
        name,
        vis: &quote!(pub),
        layout: &layout,
        cursor: &from_bound,
        decode_doc: from_doc,
        decode_all_doc: DECODE_ALL_DOC,
        decode_iter_doc: DECODE_ITER_DOC,
        peek_doc: PEEK_DOC,
        decode_exact_doc: "Decode and require every whole byte consumed (errors with `ErrorKind::TrailingBytes` otherwise).",
    }
    .expand();

    Ok(quote! {
        #guard
        #fixed_bit_len
        impl #bnb::BitDecode for #name {
            fn bit_decode<__BnbS: #bnb::__private::Source>(
                __bnb_r: &mut __BnbS,
            ) -> ::core::result::Result<Self, #bnb::__private::BitError> {
                #whole
                #magic_read
                #(#read_stmts)*
                ::core::result::Result::Ok(Self { #(#ids),* })
            }
        }

        #entry_points
    })
}
