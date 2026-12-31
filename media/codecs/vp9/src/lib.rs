//! VP9 video in packets, as stored in `WebM` and MP4.
//!
//! A packet can hold several frames, even if only one picture is shown. [`Frames`] splits
//! a packet at the boundaries in its index. Give each frame in turn to [`Headers::read`],
//! including the hidden ones. A later frame can reuse their dimensions or show one of them.
//!
//! ```no_run
//! use media_vp9::{Frames, Headers};
//!
//! # fn inspect(packets: &[&[u8]]) -> Result<(), media_vp9::Error> {
//! let mut headers = Headers::new();
//! for packet in packets {
//!     for bytes in Frames::new(packet)? {
//!         let header = headers.read(bytes)?;
//!         if header.is_shown() {
//!             let size = header.image();
//!             println!("{} by {}", size.render_width, size.render_height);
//!         }
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! Section numbers refer to the VP9 Bitstream & Decoding Process Specification, version 0.7.

#![no_std]
#![forbid(unsafe_code)]

mod bits;
mod error;
mod frames;
mod header;
mod image;
mod tiles;
mod tools;

pub use error::Error;
pub use frames::Frames;
pub use header::{Filter, Frame, FrameKind, Header, Headers, Inter, Reference};
pub use image::Image;
pub use tiles::{Tile, Tiles};
pub use tools::{LoopFilter, Quantizer, Segment, Segmentation};
