//! A packed type must never silently lose its parameters or bounds.

/// An unused generic parameter previously disappeared during expansion.
#[bnb::bitfield(u8)]
#[derive(Clone, Copy)]
struct Register<T> {
    /// Register contents.
    byte: u8,
}

/// Even a where-clause without parameters must survive expansion or be rejected.
#[bnb::bitflags(u8)]
#[derive(Clone, Copy)]
struct Flags where u8: Copy {
    /// First bit.
    ready: bool,
}

fn main() {}
