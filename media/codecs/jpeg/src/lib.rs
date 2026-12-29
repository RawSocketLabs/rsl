//! **media-jpeg** — encodes and decodes JPEG images (ITU-T T.81 and T.871), doing no I/O itself.
//!
//! ```
//! use media_jpeg::{Decoder, Encoder};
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
//!
//! // A picture may take up to 1 MiB here.
//! let decoded = Decoder::new(1 << 20).decode(&file)?;
//! assert_eq!(decoded.picture.format().layout, Layout::Yuv420);
//! assert!(!decoded.is_damaged);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # What can be made into a JPEG image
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
//! # What can be decoded
//!
//! Baseline images, as nearly all cameras and Motion JPEG have them, progressive ones, as many websites do, and other
//! sequential ones. Their samples have 8 bits. They are gray or have three planes, of which those for color may be
//! smaller. [Others](Feature) are refused by name.
//!
//! A progressive image is coarse at first and gets finer from scan to scan. It may end after any scan once there was one
//! with the first numbers of each plane. Each scan takes time however small it is, so all together may go through
//! 2<sup>28</sup> blocks of 8 by 8 samples, or 16 times through all that the image has. That is 256 scans for a gray image
//! of 8192 by 8192 pixels, while programs write about ten.
//!
//! A picture has the planes of the file. [`rendered`](media_picture::Picture::rendered) makes red, green and blue of
//! them. What other programs add, such as which side is up or a color profile, changes nothing there. [`Info`] has it.
//!
//! Damaged images are decoded as far as they can be, and [say so](Decoded::is_damaged). With restart markers in a file,
//! only what is between two of them is lost.
//!
//! [`Layout::Gray`]: media_picture::Layout::Gray
//! [`Layout::Rgb`]: media_picture::Layout::Rgb

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

mod decoder;
mod encoder;
mod tables;
mod transform;

pub use decoder::{Decoded, Decoder, Error, Feature, Info};
pub use encoder::{Chroma, EncodeError, Encoder};
