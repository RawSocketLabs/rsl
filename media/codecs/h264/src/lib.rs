//! Encodes, decodes and inspects H.264 video (ITU-T H.264, also ISO/IEC 14496-10).
//!
//! An [`Encoder`] takes progressive 8-bit YUV 4:2:0 pictures and writes one length-prefixed
//! Constrained Baseline sample per picture. [`Encoder::setup`] gives the track's parameter
//! sets before the first sample. [`Encoder::key_interval`] enables prediction from the
//! previous picture. The encoder has no I/O and needs no external codec.
//!
//! A [`Decoder`] makes pictures of the units of a stream, in all layouts and with 8 to 14 bits. Streams can be interlaced:
//! fields, and frames in which each pair of macroblocks can be two fields.
//!
//! What a stream says about its pictures can also be read without decoding them. This takes one apart into its units,
//! and reads the parameter sets and what each slice says before its samples:
//!
//! ```
//! use media_h264::{Kind, Sets, SliceKind, Units};
//!
//! # fn main() -> Result<(), media_h264::Error> {
//! # let stream = &[
//! #     0, 0, 1, 0x67, 77, 0x40, 41, 0xDA, 0x11, 0xE4,
//! #     0, 0, 1, 0x68, 0xCE, 0x38, 0x80,
//! #     0, 0, 1, 0x65, 0x88, 0x84, 0xC0,
//! # ];
//! let mut sets = Sets::new();
//! let mut keyframes = 0;
//! for unit in Units::after_start_codes(stream)? {
//!     let unit = unit?;
//!     match unit.kind {
//!         Kind::SequenceSet | Kind::PictureSet => sets.add(&unit)?,
//!         Kind::Slice | Kind::IdrSlice => {
//!             let slice = sets.slice(&unit)?;
//!             let format = slice.sequence.format();
//!             println!("{:?} slice, {}x{}", slice.kind, format.width, format.height);
//!             keyframes += u32::from(slice.idr.is_some() && slice.first == 0);
//!         }
//!         _ => {}
//!     }
//! }
//! assert_eq!(keyframes, 1);
//! # Ok(())
//! # }
//! ```
//!
//! In MP4 and Matroska files, the parameter sets are in the [`Setup`] of the track, and the units of a packet come after
//! their sizes ([`Units::sized`]).
//!
//! Everything is read as strictly as the standard says it, and the names in brackets are those that it uses. Slice
//! groups, the slice types SP and SI and data partitions can't be read, which only the Baseline and Extended profiles
//! have ([`Feature`]).

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod bits;
mod decoder;
mod encoder;
mod error;
mod picture_set;
mod scaling;
mod sequence_set;
mod sets;
mod setup;
mod slice;
mod unit;
mod usability;

pub use decoder::{Decoder, Shown};
pub use encoder::{EncodeError, Encoder};
pub use error::{Error, Feature};
pub use picture_set::{Entropy, Mix, PictureSet};
pub use scaling::Scaling;
pub use sequence_set::{Interlacing, Order, SequenceSet};
pub use sets::Sets;
pub use setup::Setup;
pub use slice::{
    Deblocking, List, Mark, Marking, Move, Place, Slice, SliceKind, Smoothed, Structure, Weight,
};
pub use unit::{Kind, Sei, SizeLen, Unit, Units};
pub use usability::{Buffering, Timing, Usability};
