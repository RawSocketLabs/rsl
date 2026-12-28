//! **media-opus** — reads the packets and the header of Opus, the audio codec (RFC 6716 and RFC 7845), doing no
//! I/O itself. It does not decode yet.
//!
//! [`Packet::read`] tells how a packet was encoded and where its frames are. [`Packet::samples_of`] only tells how
//! long it lasts, for which its first two bytes are enough. [`Head`] is what containers store once for a whole
//! stream: how many channels there are, and what to do with the sound after decoding.
//!
//! ```
//! use media_opus::{Bandwidth, Head, Mode, Packet};
//!
//! let head = Head::read(b"OpusHead\x01\x02\x38\x01\x80\xBB\0\0\0\0\0")?;
//! assert_eq!((head.channels(), head.skip), (2, 312));
//!
//! // Two frames of 20 ms, with two bytes each.
//! let packet = Packet::read(&[0xFD, 1, 2, 3, 4])?;
//! assert_eq!((packet.mode(), packet.bandwidth()), (Mode::Celt, Bandwidth::Full));
//! assert_eq!(packet.samples(), 1920);
//! assert!(packet.frames().eq([[1, 2], [3, 4]]));
//! # Ok::<(), media_opus::Error>(())
//! ```
//!
//! # Rate
//!
//! Opus sound has no rate of its own. This crate counts samples at 48,000 a second, as RFC 7845 and the containers
//! do, whatever the sound was made from.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod error;
mod head;
mod packet;

pub use error::Error;
pub use head::{Family, Head, Output};
pub use packet::{Bandwidth, Mode, Packet};

/// Samples in a second of each channel, which all lengths are counted in.
pub const RATE: u32 = 48_000;
