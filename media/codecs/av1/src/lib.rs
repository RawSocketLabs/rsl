//! Decodes AV1, the video codec of the Alliance for Open Media. So far that is what a stream says about any of its frames, and
//! the pictures of keyframes and independent intra-only frames without filters.
//!
//! [`Decoder`] makes pictures. Most encoders use at least one of the filters that it can't do yet, or have frames that depend
//! on others. It refuses those with [`Error::Unsupported`], so that no picture is quietly wrong.
//!
//! [`Headers`] only reads what a stream says about its sequences and frames:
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
//! Everything is read as strictly as the standard says it, with three exceptions. The numbers of frames aren't checked,
//! gray video may name the matrix of red, green and blue, which means nothing for it, and frames may be larger than the
//! sequence says, as SVT-AV1 makes some that are. The names in brackets are those that the standard uses, and section
//! numbers are those of its version 1.0.0 with Errata 1. Lists of tiles can't be read, which only pictures of light
//! fields have ([`Error::TileList`]).

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod bits;
mod decoder;
mod error;
mod frame;
mod headers;
mod sequence;
mod setup;
mod tile;
mod unit;

pub use decoder::{Decoder, Shown};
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
