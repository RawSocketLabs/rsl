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
//! For a new frame, [`Frame::coding`] also checks the compressed header. It reports how
//! the frame chooses transform sizes and whether a block can use more than one reference.
//! Tile bytes are left for the caller.
//!
//! Section numbers refer to the VP9 Bitstream & Decoding Process Specification, version 0.7.

#![no_std]
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate std;

mod bits;
mod boolean;
mod coding;
mod defaults;
mod error;
mod frames;
mod header;
mod image;
mod probabilities;
mod tiles;
mod tools;

pub use coding::{Coding, ReferenceMode, TransformMode};
pub use error::Error;
pub use frames::Frames;
pub use header::{Filter, Frame, FrameKind, Header, Headers, Inter, Reference};
pub use image::Image;
pub use tiles::{Tile, Tiles};
pub use tools::{LoopFilter, Quantizer, Segment, Segmentation};
