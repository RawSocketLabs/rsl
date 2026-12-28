//! The two texts that a program can write for its owner.

/// One of the two texts of a program. A program writes with
/// [`output!`](macro@crate::output) and the host reads with
/// `ProgramFd::output`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Stream {
    /// Ordinary text.
    Output = 1,

    /// Text about errors. Linux adds its own, for example when a program
    /// touches memory of an arena that is not there, or runs too long.
    Errors = 2,
}
