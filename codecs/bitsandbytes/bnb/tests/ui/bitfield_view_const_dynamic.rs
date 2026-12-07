//! `#[view(const)]` (assert const accessors) and `dynamic` (opt out of them)
//! contradict each other — rejected with a clear error naming both.

/// Sets both const and dynamic accessor policies on the same view.
#[bnb::bitfield(u8, bits = msb)]
#[derive(Clone, Copy)]
struct Lich {
    /// Three bits preceding the view.
    header: bnb::u3,

    /// View simultaneously requesting const and dynamic accessors.
    #[view(
        bits = 2,
        const,
        dynamic,
        read = |raw: bnb::u2, _s: &Self| raw,
        write = |v: bnb::u2| v
    )]
    kind: bnb::u2,

    /// Three bits following the view.
    pad: bnb::u3,
}

fn main() {}
