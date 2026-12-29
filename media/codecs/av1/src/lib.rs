//! Reads AV1, the video codec of the Alliance for Open Media, up to the samples: what a stream says about its frames, but
//! not yet the pictures themselves.
//!
//! This takes a stream apart into its units, and reads the headers of its sequences and frames:
//!
//! ```
//! use media_av1::{FrameKind, Header, Headers, Units};
//!
//! # fn main() -> Result<(), media_av1::Error> {
//! # let packet = &[];
//! let mut headers = Headers::new();
//! let mut keyframes = 0;
//! for unit in Units::new(packet) {
//!     match headers.read(&unit?)? {
//!         Some(Header::New(frame)) => {
//!             let format = frame.format();
//!             println!("{:?} frame, {}x{}", frame.kind, format.width, format.height);
//!             keyframes += u32::from(frame.kind == FrameKind::Key);
//!         }
//!         Some(Header::Again(again)) => println!("the frame in slot {} is shown", again.slot),
//!         _ => {}
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! In MP4 and Matroska files, each packet is such a list of units, and the [`Setup`] of the track has some more.
//!
//! Everything is read as strictly as the standard says it, except that the numbers of frames aren't checked, and that gray
//! video may name the matrix of red, green and blue, which means nothing for it. The names in brackets are those that it uses. Section
//! numbers are those of version 1.0.0 with Errata 1. Lists of tiles can't be read, which only pictures of light fields
//! have ([`Error::TileList`]).

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod bits;
mod error;
mod frame;
mod headers;
mod sequence;
mod setup;
mod unit;

pub use error::Error;
pub use frame::{
    Cdef, ColorGrain, Filter, FilterChange, Frame, FrameKind, Grain, GrainPoint, Inter, LoopFilter,
    Motion, MotionKind, Quantizer, Reference, Restoration, Restorer, Segment, Segmentation, Size,
    Strength, Tiles, Transforms,
};
pub use headers::{Again, Header, Headers};
pub use sequence::{Point, Sequence, Timing};
pub use setup::Setup;
pub use unit::{Kind, Layer, Unit, Units};
