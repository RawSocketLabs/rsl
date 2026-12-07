//! A `#[bin(ctx(...))]` type declares context it needs, so it has no plain
//! `decode`/`decode_exact` (and no `BitDecode` impl) — it must be decoded with
//! context via `decode_with`. Calling the plain entry point is a compile error.
use bnb::bin;

/// Context-dependent type used to check that context-free decoding is unavailable.
#[bin(ctx(tag: u8))]
struct Value {
    /// First half of the data byte.
    a: bnb::u4,

    /// Second half of the data byte.
    b: bnb::u4,
}

fn main() {
    let _ = Value::decode_exact(&[0u8]);
}
