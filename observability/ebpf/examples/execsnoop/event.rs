//! The event that the kernel program sends and the host prints.

use rsl_ebpf::{Plain, Text};

/// One attempt to run a program.
#[derive(Clone, Copy, Plain)]
#[repr(C)]
pub(crate) struct Exec {
    /// Process ID in the high half and thread ID in the low half.
    pub(crate) identity: u64,

    /// Name of the calling thread, before the new program replaces it.
    pub(crate) command: Text<16>,

    /// Path of the program, cut off after 127 bytes. Empty if the kernel
    /// could not read it.
    pub(crate) filename: Text<128>,
}
