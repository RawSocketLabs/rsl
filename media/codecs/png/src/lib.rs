//! **media-png** — encodes PNG images (W3C, third edition), doing no I/O itself.
//!
//! ```
//! use media_picture::{Color, Edges, Format, Frame, Layout};
//! use media_png::Encoder;
//!
//! // 256 by 100, from black on the left to red on the right.
//! let mut format = Format::new(256, 100, Layout::Rgb, 8);
//! format.color = Color::SRGB;
//! let mut frame = Frame::<u8>::new(format, Edges::default(), 1 << 20)?;
//! for row in frame.stored_mut(0).rows_mut() {
//!     for (sample, value) in row.iter_mut().zip(0..=255) {
//!         *sample = value;
//!     }
//! }
//!
//! let file = Encoder::new().encode(&frame.into())?;
//! assert!(file.starts_with(b"\x89PNG"));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # What can be a PNG image
//!
//! PNG has grayscale or red, green and blue, so pictures are [`Layout::Gray`] or [`Layout::Rgb`]. It has samples of 8
//! or 16 bits, and also of fewer in some cases, which this encoder does not make. Any other picture is refused and not
//! converted, as there is more than one way to do it.
//!
//! # Colors
//!
//! A file says what its colors mean if the picture does. For sRGB that is a chunk that every program knows (`sRGB`), and
//! for others one with the numbers of ITU-T H.273 (`cICP`). Programs that don't know this take the image to be sRGB.
//! If the primaries or the transfer characteristics are not known, the file says nothing. If only the
//! [`Range`] is not, it is full, as in nearly all images.
//!
//! # Size
//!
//! Each row is filtered in the way that makes for the smallest numbers, and compressed as strongly as with zlib's
//! default level. The same picture gives the same file on every machine. There are no levels to choose from.
//!
//! [`Layout::Gray`]: media_picture::Layout::Gray
//! [`Layout::Rgb`]: media_picture::Layout::Rgb
//! [`Range`]: media_picture::Range

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

mod chunk;
mod encoder;
mod error;
mod filter;

pub use encoder::Encoder;
pub use error::Error;
