//! A field targeted by `auto_len(...)` cannot also carry a codec directive — the
//! clone-and-fill write would silently drop it, desyncing encode from decode.
use bnb::{WireLen, bin};

/// Nested header containing the candidate derived count.
#[bin(big)]
#[derive(Clone)]
struct Hdr {
    /// Stored count referenced by the containing message.
    n: WireLen<u16>,
}

/// Checks that a mapped field cannot also receive a derived count.
#[bin(big, auto_len(hdr.n = count(items)))]
struct Msg {
    /// Mapped header targeted by the nested length directive.
    #[bw(map = |h: &Hdr| h.clone())]
    hdr: Hdr,

    /// Elements used to derive the count.
    #[br(count = hdr.n.to_count())]
    items: Vec<u8>,
}

fn main() {}
