//! zlib (RFC 1950): DEFLATE with two bytes before it and a checksum after it.
//!
//! ```
//! use compression::zlib::Decoder;
//!
//! let stream = [
//!     0x78, 0x9c, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00, 0x06, 0x2c, 0x02, 0x15,
//! ];
//! assert_eq!(Decoder::decode(&stream, 100)?, b"hello");
//! # Ok::<(), compression::zlib::Error>(())
//! ```

mod adler;
mod decoder;
mod encoder;
mod error;

pub use decoder::Decoder;
pub use encoder::Encoder;
pub use error::Error;
