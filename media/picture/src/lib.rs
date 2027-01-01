//! **media-picture** — decoded pictures, as decoders hand them over and encoders take them.
//!
//! A [`Frame`] has the samples of one picture, each plane by itself: one of brightness and two of color, or red, green
//! and blue. Its [`Format`] says how large it is, how the planes are laid out and what the samples mean. A sample is a
//! `u8` with up to 8 bits or a `u16` with up to 16, of which [`Format::bits`] says how many are used, and a [`Picture`]
//! is a frame of either.
//!
//! ```
//! use media_picture::{Edges, Error, Format, Frame, Layout, Picture};
//!
//! /// The mean brightness, from 0 to 255 if the samples have 8 bits.
//! fn brightness(picture: &Picture) -> u64 {
//!     // A generic function would do for both, but this shows what there is.
//!     let (sum, count) = match picture {
//!         Picture::Eight(frame) => frame.plane(0).rows().flatten().fold((0, 0), |(sum, count), &sample| {
//!             (sum + u64::from(sample), count + 1)
//!         }),
//!         Picture::Sixteen(frame) => frame.plane(0).rows().flatten().fold((0, 0), |(sum, count), &sample| {
//!             (sum + u64::from(sample), count + 1)
//!         }),
//!     };
//!     sum / count
//! }
//!
//! // 4 by 2, in 8 bits, with a quarter as many samples of color. It may take up to 1000 bytes.
//! let format = Format::new(4, 2, Layout::Yuv420, 8);
//! let mut frame = Frame::<u8>::new(format, Edges::default(), 1000)?;
//! for row in frame.stored_mut(0).rows_mut() {
//!     row.copy_from_slice(&[10, 20, 30, 40]);
//! }
//! assert_eq!(frame.plane(1).width(), 2);
//! assert_eq!(brightness(&frame.into()), 25);
//! # Ok::<(), Error>(())
//! ```
//!
//! # What is stored and what is shown
//!
//! Decoders work in blocks, so they store pictures up to the next whole one: 1080 rows of H.264 take 1088. The rest is
//! still needed to decode others, but not to be seen. [`Frame::plane`] gives what is shown, and [`Frame::stored`] all.
//!
//! # Sizes
//!
//! A file can claim any size, so [`Frame::new`] takes a limit in bytes, and running out of memory is an error too.
//!
//! # Pictures to look at
//!
//! [`Picture::rendered`] makes a smaller picture in red, green and blue, turned as it is to be seen.
//!
//! ```
//! use media_picture::{Color, Edges, Error, Format, Frame, Layout, Picture, Rendering};
//!
//! let film = Format::new(1920, 1080, Layout::Yuv420, 8);
//! let picture = Picture::from(Frame::<u8>::new(film, Edges::default(), 1 << 22)?);
//! let small = picture.rendered(Color::UNKNOWN, &Rendering::new(320, 180))?;
//! assert_eq!(small.format().layout, Layout::Rgb);
//! assert_eq!(small.format().color, Color::SRGB);
//! # Ok::<(), Error>(())
//! ```
//!
//! How opaque a picture is comes as another, gray one. [`Picture::rendered_with_alpha`] gives both for the smaller
//! picture, and [`Picture::rendered_on_white`] is for files that can't be transparent.
//!
//! # Color profiles
//!
//! Colors are named by the numbers of ITU-T H.273, but many images come with a color profile (ICC) instead.
//! [`Color::of_profile`] finds the numbers for those that describe well-known colors, such as sRGB and Display P3. Others,
//! such as Adobe RGB, can't be rendered exactly.

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

mod color;
mod error;
mod format;
mod frame;
mod plane;
mod profile;
mod render;
mod sample;

pub use color::{Color, Range};
pub use error::Error;
pub use format::{Format, Layout, Siting};
pub use frame::{Edges, Frame, Picture};
pub use plane::{Plane, PlaneMut};
pub use render::{Rendering, Turn};
pub use sample::Sample;
