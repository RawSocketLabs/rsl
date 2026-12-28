//! **media-flac** — decodes FLAC, the lossless audio codec (RFC 9639), doing no I/O itself.
//!
//! A [`Decoder`] turns one frame at a time into a [`Block`] of samples. [`Setup`] reads what comes
//! before the frames in a `.flac` file, which is also how Matroska describes a track, and MP4 but for
//! the first four bytes.
//!
//! ```
//! use media_flac::{Block, Decoder, Error, Setup};
//!
//! /// Decodes a `.flac` file that is in memory, and gives how many samples each channel has.
//! fn decode(file: &[u8]) -> Result<usize, Error> {
//!     let setup = Setup::read(file)?;
//!     let mut decoder = Decoder::new(setup.info);
//!     let mut block = Block::new();
//!     let mut rest = &file[setup.size..];
//!     let mut samples = 0;
//!     while !rest.is_empty() {
//!         let size = decoder.decode_prefix(rest, &mut block)?;
//!         rest = &rest[size..];
//!         samples += block.len();
//!         // `block.channel(0)` is the left one, or the only one.
//!     }
//!     Ok(samples)
//! }
//! # assert!(decode(b"RIFF").is_err());
//! ```
//!
//! # Packets and streams
//!
//! Containers keep one frame per packet, so there [`Decoder::decode_packet`] takes all of it, and
//! too few or too many bytes are damage. A `.flac` file is one frame after the other and does not
//! say how long each is. [`Decoder::decode_prefix`] gives the size of the frame it decoded, or
//! [`ErrorKind::Short`] if there has to be more of it. As it then starts over, give it twice as much
//! each time.
//!
//! # Damage
//!
//! Every frame has two checksums and depends on no other. If one is damaged the block is empty, and
//! the [`Error`] has the frame's header if that was sound. After such an error,
//! [`Decoder::find_frame`] looks for the next one.
//!
//! In input made to be slow, every few bytes can look like the start of a long frame, and trying each
//! takes as long as decoding one. So limit how often you try in a file that you do not trust.
//!
//! What a frame decodes to is checked at every step. A sample that does not fit its size is an
//! error and never wraps around.
//!
//! # What it leaves to the caller
//!
//! - The rate, sample size and channels can change from one frame to the next, and need not be those
//!   of the [`StreamInfo`].
//! - Only the last frame may have fewer than [`StreamInfo::MIN_BLOCK`] samples.
//! - Frames have a [`Number`], which shows where some are missing. Nothing is made up for them.
//! - [`StreamInfo::md5`] is the checksum of all samples. [`Block::put_md5_input`] gives what to
//!   compute it of.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod bits;
mod block;
mod decoder;
mod error;
mod header;
mod metadata;
mod predictor;
mod residual;
mod subframe;
mod sum;

pub use block::Block;
pub use decoder::Decoder;
pub use error::{Error, ErrorKind};
pub use header::{FrameHeader, Number};
pub use metadata::{BlockKind, ChannelMask, MetadataBlock, Setup, StreamInfo};
