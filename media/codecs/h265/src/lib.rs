//! H.265 (HEVC) video in elementary streams, MP4 and Matroska.
//!
//! In a byte stream, a start code marks each NAL unit. In a packet from a
//! container, a length precedes each one. Both give the original [`Unit::bytes`],
//! including the two-byte header and any emulation prevention bytes.
//!
//! ```
//! use media_h265::{Kind, Units};
//!
//! let stream = [0, 0, 0, 1, 0x46, 1, 0x10, 0, 0, 1, 0x48, 1];
//! let mut units = Units::after_start_codes(&stream)?;
//! let first = units.next().unwrap()?;
//! assert_eq!(first.kind, Kind::Delimiter);
//! assert_eq!(first.payload()?.as_ref(), [0x10]);
//! assert_eq!(units.next().unwrap()?.kind, Kind::EndOfSequence);
//! assert!(units.next().is_none());
//! # Ok::<_, media_h265::Error>(())
//! ```
//!
//! For a track, read its [`Setup`] once and use the same length width for
//! every packet with that setup.
//!
//! ```no_run
//! use media_h265::{Error, Kind, Setup, Units};
//!
//! fn has_idr(config: &[u8], packet: &[u8]) -> Result<bool, Error> {
//!     let setup = Setup::new(config)?;
//!     for unit in Units::sized(packet, setup.size_len) {
//!         if matches!(unit?.kind, Kind::Slice(19 | 20)) {
//!             return Ok(true);
//!         }
//!     }
//!     Ok(false)
//! }
//! ```
//!
//! In a stream, pass a [`Kind::VideoSet`] unit to [`VideoSet::new`] to
//! read the layer sets, picture buffering limits and any clock. Parameter
//! sets are bounded to 32 MiB each before removing escape bytes.
//!
//! Use [`SequenceSet`] for the picture format and reference sets. Its
//! [`format`](SequenceSet::format) applies the conformance window. The
//! optional display margins in [`Usability::display`] are additional.
//!
//! ```no_run
//! use media_h265::{Error, Kind, SequenceSet, Units};
//!
//! fn first_size(stream: &[u8]) -> Result<Option<(u32, u32)>, Error> {
//!     for unit in Units::after_start_codes(stream)? {
//!         let unit = unit?;
//!         if unit.kind == Kind::SequenceSet && unit.layer == 0 {
//!             let sequence = SequenceSet::new(&unit)?;
//!             return Ok(sequence.format().map(|f| (f.width, f.height)));
//!         }
//!     }
//!     Ok(None)
//! }
//! ```
//!
//! Read a [`PictureSet`] before or after its sequence. Pass the matching
//! [`SequenceSet`] to [`PictureSet::grid`] to check their coding tools and
//! map picture raster addresses to the order in which tiles are decoded.
//!
//! Keep [`Sets`] across packets with the same configuration. A PPS can
//! arrive before its sequence or video set. Resolve it when a slice
//! selects it, so replacements under the same ID take effect.
//!
//! ```no_run
//! use media_h265::{Error, Sets, Setup, Units};
//!
//! fn update(config: &[u8], packet: &[u8]) -> Result<Sets, Error> {
//!     let setup = Setup::new(config)?;
//!     let mut sets = Sets::from_setup(&setup)?;
//!     for unit in Units::sized(packet, setup.size_len) {
//!         sets.add(&unit?)?;
//!     }
//!     Ok(sets)
//! }
//! ```
//!
//! Pass each slice unit to [`Sets::slice`] for the header, active parameter
//! sets and entry points. [`Segment::subsets`] borrows the unescaped data
//! for each tile or wavefront row. [`EntryPoint::stored`] addresses the
//! same subset in the original packet relative to the unit's first byte.
//!
//! Decode the first displayed picture from a byte stream. A picture can
//! span multiple units, and B pictures can delay output. With a track
//! configuration, start with [`Sets::from_setup`] and feed the units from
//! [`Units::sized`]. Supply each packet's presentation timestamp to
//! [`Decoder::push`]. [`Shown::time`] follows its picture into display order.
//!
//! For the full video, drain [`Decoder::next_picture`] after each unit
//! and again after [`Decoder::finish`]. Keep the decoder across access
//! unit delimiters and in-band parameter set replacements. An end of
//! sequence NAL ends prediction. The next random access point decides
//! whether to discard delayed output from that sequence.
//!
//! ```
//! use media_h265::{Decoder, Error, Sets, Shown, Units};
//!
//! fn first(bytes: &[u8]) -> Result<Option<Shown>, Error> {
//!     let mut decoder = Decoder::new(Sets::new(), 128 << 20);
//!     for unit in Units::after_start_codes(bytes)? {
//!         decoder.push(&unit?, None)?;
//!         if let Some(shown) = decoder.next_picture() {
//!             return Ok(Some(shown));
//!         }
//!     }
//!     decoder.finish()?;
//!     Ok(decoder.next_picture())
//! }
//!
//! let clip = include_bytes!("../tests/clips/ramp420.hevc");
//! let shown = first(clip)?.unwrap();
//! assert_eq!(shown.picture.format().width, 34);
//! assert_eq!(shown.picture.format().luma_bits, 10);
//! # Ok::<_, Error>(())
//! ```
//!
//! Section numbers refer to ITU-T H.265, edition 11.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod bits;
mod blocks;
mod decoder;
mod error;
mod picture_set;
mod profile;
mod references;
mod scaling;
mod segment;
mod sequence_set;
mod sets;
mod setup;
mod slice;
mod slice_references;
mod tiles;
mod timing;
mod unit;
mod units;
mod usability;
mod video_set;
mod weights;

pub use blocks::{Blocks, Pcm};
pub use decoder::{Decoder, Shown};
pub use error::Error;
pub use picture_set::{Deblocking, PictureRange, PictureSet};
pub use profile::ProfileTierLevel;
pub use references::{LongTerm, ShortTerm};
pub use scaling::ScalingLists;
pub use segment::{EntryPoint, Segment};
pub use sequence_set::{RangeExtension, SequenceSet};
pub use sets::{Resolved, Sets};
pub use setup::{Array, Setup};
pub use slice::{Prediction, Slice, SliceKind};
pub use slice_references::{LongReference, References};
pub use tiles::{Grid, Tiles};
pub use timing::{Ordering, Timing};
pub use unit::{Kind, Unit};
pub use units::{SizeLen, Units};
pub use usability::{Restrictions, Usability};
pub use video_set::VideoSet;
pub use weights::{Weight, Weights};
