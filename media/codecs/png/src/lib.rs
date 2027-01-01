//! **media-png** — encodes and decodes PNG images (W3C, third edition), doing no I/O itself.
//!
//! ```
//! use media_picture::{Color, Edges, Format, Frame, Layout};
//! use media_png::{Decoder, Encoder};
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
//!
//! // A picture may take up to 1 MiB here.
//! let decoded = Decoder::new(1 << 20).decode(&file)?;
//! assert_eq!(decoded.picture.format().color, Color::SRGB);
//! assert!(decoded.alpha.is_none() && !decoded.is_damaged);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # What can be made into a PNG image
//!
//! PNG has grayscale or red, green and blue, so pictures are [`Layout::Gray`] or [`Layout::Rgb`]. It has samples of 8
//! or 16 bits, and also of fewer in some cases, which this encoder does not make. Any other picture is refused and not
//! converted, as there is more than one way to do it.
//!
//! How opaque each pixel is comes as [another picture](Encoder::encode_with_alpha), as it does from the decoder.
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
//! # What can be decoded
//!
//! All kinds of images that the standard has. Those with a table of colors become red, green and blue. Samples of 1, 2 or
//! 4 bits become 8 bits, from black to white as before. Of an animation, only the still image is decoded.
//!
//! How opaque the pixels are is a [picture of its own](Decoded::alpha), as the colors of a picture stay what they are in
//! the file. A program that shows only the colors may show some that were not meant to be seen.
//!
//! What the colors mean is read from `cICP` and `sRGB`. A color profile (`iCCP`) is not read there. If it counts more
//! than `sRGB` or is all there is, the colors are unknown. [`Info`] has it, and also what a camera noted (`eXIf`), such
//! as which side is up. The older `gAMA` and `cHRM` are not read, and neither is text, the shape of the pixels
//! (`pHYs`), how many bits of a sample count (`sBIT`) or what HDR was made for (`mDCV`, `cLLI`).
//!
//! Damaged images are decoded as far as they can be, and [say so](Decoded::is_damaged). All rows are compressed as one,
//! so most of what comes after the damage is lost, or wrong. An interlaced image is all there from its first
//! part on, only coarser. What the standard forbids, but leaves no doubt of what is meant, is no damage: a table with more
//! colors than there are numbers for, one in a gray image, or some bytes more than the rows have.
//!
//! [`Layout::Gray`]: media_picture::Layout::Gray
//! [`Layout::Rgb`]: media_picture::Layout::Rgb
//! [`Range`]: media_picture::Range

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

mod chunk;
mod decoder;
mod encoder;
mod filter;

pub use decoder::{Decoded, Decoder, Error, Info};
pub use encoder::{EncodeError, Encoder};
