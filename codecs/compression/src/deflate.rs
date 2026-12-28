//! DEFLATE (RFC 1951), the compression in zlib, gzip, PNG and ZIP.
//!
//! A [`Decoder`] takes the stream in pieces of any size, and says when it is over:
//!
//! ```
//! use compression::deflate::Decoder;
//! use compression::{Decompressor, Flush};
//!
//! let stream = [0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00];
//! let mut decoder = Decoder::new(1 << 20);
//! let mut text = Vec::new();
//! decoder.decompress(&stream[..3], &mut text, Flush::None)?;
//! decoder.decompress(&stream[3..], &mut text, Flush::Finish)?;
//! assert_eq!(text, b"hello");
//! assert!(decoder.is_finished());
//! # Ok::<(), compression::deflate::Error>(())
//! ```
//!
//! An [`Encoder`] makes one.

mod bits;
mod block;
mod code;
mod decoder;
mod encoder;
mod error;
mod finder;
mod lengths;
mod tables;
mod writer;

pub use decoder::Decoder;
pub use encoder::Encoder;
pub use error::Error;

/// How far back a repetition can start, in bytes.
const WINDOW: usize = 32_768;
