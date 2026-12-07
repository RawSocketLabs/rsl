//! `#[view(const)]` asserts const accessors, so a view whose raw type is invisible
//! to the const dispatch (no closure annotations, no `raw = <ty>`) must be a clear
//! error — not the quiet fallback to the runtime closure-call form.

/// Requests a const view without exposing its raw conversion type.
#[bnb::bitfield(u8, bits = msb)]
#[derive(Clone, Copy)]
struct Lich {
    /// Three bits preceding the view.
    header: bnb::u3,

    /// View whose closure parameter and result leave the raw type unspecified.
    #[view(
        bits = 2,
        const,
        read = |raw, _s| raw,
        write = |v| v
    )]
    kind: bnb::u2,

    /// Three bits following the view.
    pad: bnb::u3,
}

fn main() {}
