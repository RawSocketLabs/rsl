//! **media-opus** — decodes Opus, the audio codec (RFC 6716, with the changes of RFC 8251), and reads the header that
//! containers have for it (RFC 7845). It does no I/O itself.
//!
//! The codec has two parts: CELT, which is made for music and short delays, and SILK, which is for speech. For now, all
//! packets of a stream have to be of the same part. Those that need both at once, which is called hybrid mode, are
//! refused.
//!
//! ```
//! use media_opus::{Block, Decoder, Head};
//!
//! // What a container has for the whole stream: two channels, of which the first 312 samples are not to be played.
//! let head = Head::read(b"OpusHead\x01\x02\x38\x01\x80\xBB\0\0\0\0\0")?;
//! assert_eq!((head.channels(), head.skip), (2, 312));
//!
//! let mut decoder = Decoder::new(&head);
//! let mut block = Block::new();
//! // A packet with 20 ms of silence.
//! decoder.decode(&[0xFC, 0xFF, 0xFE], &mut block)?;
//! assert_eq!(block.len(), 960);
//! assert!(block.channel(0).iter().all(|sample| *sample == 0.0));
//! # Ok::<(), media_opus::Error>(())
//! ```
//!
//! [`Packet::read`] tells how a packet was encoded and where its frames are, without decoding it, and
//! [`Packet::samples_of`] only how long it lasts, for which its first two bytes are enough.
//!
//! # Rate
//!
//! Opus sound has no rate of its own. This crate decodes to 48,000 samples a second and counts all lengths in them, as
//! RFC 7845 and the containers do, whatever the sound was made from.
//!
//! # Licence
//!
//! The tables, and the order in which numbers are computed, are from the reference decoder in RFC 6716 and its changes
//! in RFC 8251. Their licences ask for the notices in `LICENSE-RFC6716` and `LICENSE-RFC8251` to go along with programs
//! that use this crate.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod block;
mod celt;
mod decoder;
mod error;
mod head;
mod math;
mod packet;
mod range;
mod silk;
mod stream;

pub use block::Block;
pub use decoder::Decoder;
pub use error::Error;
pub use head::{Family, Head, Output};
pub use packet::{Bandwidth, Mode, Packet};

/// Samples in a second of each channel, which all lengths are counted in.
pub const RATE: u32 = 48_000;
