//! What the argument test's kernel program reports to the guest.

use rsl_ebpf::{Plain, Text};

/// One observed event of the test thread.
#[derive(Clone, Copy, Plain)]
#[repr(C)]
pub(crate) struct Seen {
    /// Which program sent this.
    pub(crate) program: u64,

    /// Integers from the arguments, or a helper's negative error.
    pub(crate) values: [i64; 4],

    /// Text behind a pointer argument.
    pub(crate) text: Text<32>,
}
