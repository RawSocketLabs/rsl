//! The two types that samples are kept in.

use alloc::sync::Arc;
use core::fmt::Debug;

use crate::{Frame, Picture};

/// A type that samples are kept in: `u8` if they have 8 bits or fewer, or `u16`. There are no others.
pub trait Sample:
    Copy
    + Debug
    + Default
    + Ord
    + From<u8>
    + TryFrom<u16, Error: Debug>
    + Into<u16>
    + Send
    + Sync
    + sealed::Sealed
    + 'static
{
    /// How many bits it has.
    const BITS: u8;

    /// The picture that a frame of such samples is.
    fn picture(frame: Arc<Frame<Self>>) -> Picture;
}

impl Sample for u8 {
    const BITS: u8 = 8;

    fn picture(frame: Arc<Frame<Self>>) -> Picture {
        Picture::Eight(frame)
    }
}

impl Sample for u16 {
    const BITS: u8 = 16;

    fn picture(frame: Arc<Frame<Self>>) -> Picture {
        Picture::Sixteen(frame)
    }
}

mod sealed {
    /// Keeps other crates from adding types.
    pub trait Sealed {}

    impl Sealed for u8 {}

    impl Sealed for u16 {}
}
