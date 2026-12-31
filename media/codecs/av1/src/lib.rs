//! Reads and writes AV1, the video codec of the Alliance for Open Media.
//!
//! [`Encoder::lossless`] produces independent 8-bit 4:2:0 keyframes for MP4 and Matroska.
//!
//! [`Decoder`] takes units in stream order and returns pictures in display order. It keeps the pictures needed for
//! prediction and applies deblocking, directional filtering, upscaling and restoration. Film grain is added when a
//! picture is shown, including when the stream asks to show an earlier picture again.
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
//! For inspection, [`Units::colors`] reads only through the color range of the first sequence header.
//! Decoding checks the complete header. Frame numbers aren't checked, gray video may name the matrix of red,
//! green and blue, and frames may be larger than the sequence says, as SVT-AV1 makes some that are.
//! The names in brackets are those that the standard uses, and section
//! numbers are those of its version 1.0.0 with Errata 1. [`TileList`] reads the lists of tiles used in light fields.
//! Use [`Decoder::camera`] with external anchor pictures to decode individual entries. Ordinary
//! decoding returns [`Error::TileList`] for these lists.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod bits;
mod decoder;
mod encoder;
mod error;
mod frame;
mod headers;
mod list;
mod sequence;
mod setup;
mod tile;
mod unit;

pub use decoder::{Camera, Decoder, Shown};
pub use encoder::{EncodeError, Encoder};
pub use error::Error;
pub use frame::{
    Cdef, ColorGrain, Filter, FilterChange, Frame, FrameKind, Grain, GrainPoint, Inter, LoopFilter,
    Motion, MotionKind, Quantizer, Reference, Restoration, Restorer, Segment, Segmentation, Size,
    Strength, Tiles, Transforms,
};
pub use headers::{Again, Header, Headers};
pub use list::{TileEntry, TileList};
pub use sequence::{ColorDescription, Point, Sequence, Timing};
pub use setup::Setup;
pub use unit::{AnnexB, Kind, Layer, Unit, Units};
