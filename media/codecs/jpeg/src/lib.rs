//! **media-jpeg** — encodes JPEG images (ITU-T T.81 and T.871), doing no I/O itself.
//!
//! ```
//! use media_jpeg::Encoder;
//! use media_picture::{Color, Edges, Format, Frame, Layout};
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
//! let file = Encoder::new(90)?.encode(&frame.into())?;
//! assert!(file.starts_with(b"\xFF\xD8"));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # What can be a JPEG image
//!
//! Pictures are [`Layout::Gray`] or [`Layout::Rgb`], with 8 bits and the colors of sRGB, or none that are known. These are
//! the images that every program can open. A picture with more bits or other colors would look wrong without being
//! converted first, so it is refused.
//!
//! # Quality and size
//!
//! A JPEG image is never exactly the picture it was made of. The [quality](Encoder::new) says how close it is. 90 is
//! good for photographs. How fine the colors are is a [choice of its own](Chroma) and doesn't depend on it.
//!
//! The codes of a file are made for its image, which most programs only do if they are told to. The same picture gives
//! the same file on every machine.
//!
//! [`Layout::Gray`]: media_picture::Layout::Gray
//! [`Layout::Rgb`]: media_picture::Layout::Rgb

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

mod codes;
mod encoder;
mod error;
mod planes;
mod tables;
mod tokens;
mod transform;

pub use encoder::{Chroma, Encoder};
pub use error::Error;
