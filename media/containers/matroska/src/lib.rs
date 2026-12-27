//! **media-matroska** — reads Matroska and `WebM` files (RFC 9559), doing no I/O itself.
//!
//! A [`Reader`] takes bytes and gives [`Event`]s: the file's [`Info`], each [`Track`], then every
//! [`Block`] of frames with its times and where its bytes are. It does not copy frames or decode
//! them.
//!
//! ```
//! use media_matroska::{Error, Event, Reader, Step};
//!
//! /// Lists a file that is in memory, or mapped into it.
//! fn list(file: &[u8]) -> Result<(), Error> {
//!     let mut reader = Reader::new();
//!     reader.set_len(file.len() as u64);
//!     loop {
//!         match reader.read(0, file)? {
//!             Step::Event(Event::Track(track)) => println!("{}: {}", track.index, track.codec),
//!             Step::Event(Event::Block(block)) => {
//!                 for packet in block.packets() {
//!                     println!("{}: {:?} ns", packet.track, packet.pts);
//!                 }
//!             }
//!             Step::Event(Event::Damaged(fault)) => eprintln!("skipped: {fault}"),
//!             Step::Event(_) => {}
//!             Step::Done => return Ok(()),
//!             Step::Need(range) => unreachable!("all of it was given, yet {range:?} is needed"),
//!         }
//!     }
//! }
//! # assert!(list(b"RIFF").is_err());
//! ```
//!
//! The `list` example does the same for a file that is read a piece at a time.
//!
//! Nothing is passed over in silence. An element this crate does not interpret is reported with
//! its place in the file, and so is a fault that spoils one track or block but not the rest.
//!
//! # Limits
//!
//! - `CRC-32` elements are reported but not checked, and Cues are reported but not read.
//! - Text that is not UTF-8 has the bad bytes replaced by U+FFFD.
//! - EBML is read by hand instead of with `bitsandbytes`: an element is two integers of varying
//!   width, and everything inside is chosen by ID, in any order.

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

mod block;
mod ebml;
mod error;
mod info;
mod reader;
mod track;

pub use block::Block;
pub use ebml::{Element, Id};
pub use error::{Error, ErrorKind};
pub use info::{Header, Info, Segment};
pub use reader::{Event, Reader, Step};
pub use track::{Audio, Kind, Language, Track, Video};
