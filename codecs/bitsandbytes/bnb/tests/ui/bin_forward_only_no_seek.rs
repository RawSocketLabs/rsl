//! `#[bin(forward_only)]` pins a `Source`-only bound, so a seek directive
//! (`restore_position`) is a compile error.
use bnb::bin;

/// Forward-only decoder requesting a cursor rewind.
#[bin(forward_only)]
struct Frame {
    /// First four bits consumed before the peek.
    a: bnb::u4,

    /// Peek that would require restoring an earlier position.
    #[br(restore_position)]
    peek: u8,

    /// Word read after the peek.
    value: u16,
}

fn main() {}
