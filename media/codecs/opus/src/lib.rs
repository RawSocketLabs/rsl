//! **media-opus** encodes and decodes Opus packets (RFC 6716 with the changes of RFC 8251)
//! and reads and writes the identification header (RFC 7845). It does no I/O itself.
//!
//! Use [`Encoder`] to make full-band CELT packets of 20 ms from mono or stereo samples
//! at 48 kHz. See [`Encoder::finish`] for the last block. [`Decoder`] accepts all three modes.
//!
//! The codec has two parts: CELT, which is made for music and short delays, and SILK, which is for speech. A stream can
//! go from one to the other with any packet, or use both at once, which is called hybrid mode.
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
//! # Missing packets
//!
//! A frame can be empty, which encoders use for pauses. The decoder then makes up sound that goes on from the last one,
//! and [`Block::concealed`] says how much. For a packet that got lost, decode one that says how long it was and has
//! nothing else, such as `[0xFC]` for 20 ms:
//!
//! ```
//! # use media_opus::{Block, Decoder, Head};
//! # let mut decoder = Decoder::new(&Head::stereo());
//! # let mut block = Block::new();
//! decoder.decode(&[0xFC], &mut block)?;
//! assert_eq!((block.len(), block.concealed()), (960, 960));
//! # Ok::<(), media_opus::Error>(())
//! ```
//!
//! # More than two channels
//!
//! Sound for more than two speakers is made of several streams of one or two channels each. A packet of the container
//! then has one packet for every stream, and [`Decoder::decode`] takes them all at once. [`Family`] says in which order
//! the channels are. In place of one that got lost, all but the last need a size too, which is 0. With two streams that
//! is `[0xFC, 0, 0xFC]`.
//!
//! # Licence
//!
//! The tables, and the order in which numbers are computed, are from the reference decoder in RFC 6716 and its changes
//! in RFC 8251, and what is heard for empty frames is from libopus 1.6. Their licences ask for the notices in
//! `LICENSE-RFC6716`, `LICENSE-RFC8251` and `LICENSE-LIBOPUS` to go along with programs that use this crate.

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
pub use celt::encoder::{EncodeError, Encoder};
pub use decoder::Decoder;
pub use error::Error;
pub use head::{Family, Head, Output};
pub use packet::{Bandwidth, Mode, Packet};

/// Samples in a second of each channel, which all lengths are counted in.
pub const RATE: u32 = 48_000;
