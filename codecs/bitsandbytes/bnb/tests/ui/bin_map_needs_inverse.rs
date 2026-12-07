//! A read-side `#[br(map = …)]` transforms the wire repr into a non-`Bits` field
//! type, so encoding needs the inverse `#[bw(map = …)]`. Omitting it is an error.
use bnb::bin;

/// Domain wrapper produced by the read-side conversion.
#[derive(Clone)]
struct Wrapped(u16);

/// Provides a field read mapping without a matching write mapping.
#[bin]
struct Frame {
    /// Four-bit prefix before the mapped value.
    tag: bnb::u4,

    /// Wrapped integer lacking its inverse wire conversion.
    #[br(map = |raw: u16| Wrapped(raw))]
    value: Wrapped,
}

fn main() {}
