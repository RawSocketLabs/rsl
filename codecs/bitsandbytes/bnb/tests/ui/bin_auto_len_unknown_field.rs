//! `auto_len` naming a field that doesn't exist is a clear error, not a silently-ignored
//! spec that leaves the nested `WireLen` unresolved.
use bnb::{WireLen, bin};

/// Nested header containing the candidate derived count.
#[bin(big)]
#[derive(Clone)]
struct Hdr {
    /// Stored count referenced by the containing message.
    n: WireLen<u16>,
}

/// Exercises an unknown field in the destination path of a derived length.
#[bin(big, auto_len(headr.n = count(items)))]
struct Msg {
    /// Actual stored header, distinct from the misspelled destination.
    hdr: Hdr,

    /// Elements whose count should reach the header.
    #[br(count = hdr.n.to_count())]
    items: Vec<u8>,
}

fn main() {}
