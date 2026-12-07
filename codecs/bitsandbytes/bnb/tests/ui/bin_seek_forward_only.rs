//! `#[bin(forward_only)]` pins a `Source`-only bound, so `#[br(seek = …)]` (which
//! needs to seek) is a compile error — symmetric with `restore_position`.
use bnb::bin;

/// Forward-only message attempting to seek to an absolute position.
#[bin(forward_only)]
struct Frame {
    /// Leading byte before the requested seek.
    ptr: u8,

    /// Byte to be read at the requested offset.
    #[br(seek = 16u32)]
    target: u8,
}

fn main() {}
