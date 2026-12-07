//! `auto_len` targeting the same `field.nested` twice is a compile error — the second
//! resolve would be a silent no-op.
use bnb::{WireLen, bin};

/// Nested header containing the candidate derived count.
#[bin(big)]
#[derive(Clone)]
struct Hdr {
    /// Stored count referenced by the containing message.
    n: WireLen<u16>,
}

/// Rejects two sources for the same nested count.
#[bin(big, auto_len(hdr.n = count(a), hdr.n = count(b)))]
struct Msg {
    /// Header containing the disputed count.
    hdr: Hdr,

    /// First collection assigned to the count.
    #[br(count = hdr.n.to_count())]
    a: Vec<u8>,

    /// Second collection assigned to the same count.
    #[br(count = hdr.n.to_count())]
    b: Vec<u8>,
}

fn main() {}
