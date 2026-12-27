//! **media-isobmff** — reads MP4 and `QuickTime` files, fragmented ones included, doing no I/O
//! itself.
//!
//! A [`Reader`] takes bytes and gives [`Event`]s: the [`Movie`], each [`Track`], then the
//! [`Samples`] of each, whose [`packets`](Samples::packets) say when a frame is shown and where its
//! bytes are. It does not copy frames or decode them.
//!
//! ```
//! use media_isobmff::{Error, Event, Reader, Step};
//!
//! /// Lists a file that is in memory, or mapped into it.
//! fn list(file: &[u8]) -> Result<(), Error> {
//!     let mut reader = Reader::new();
//!     reader.set_len(file.len() as u64);
//!     loop {
//!         match reader.read(0, file)? {
//!             Step::Event(Event::Track(track)) => println!("{}: {}", track.index, track.handler),
//!             Step::Event(Event::Samples(samples)) => {
//!                 for packet in samples.packets() {
//!                     println!("{}: {:?} ticks", packet.track, packet.pts);
//!                 }
//!             }
//!             Step::Event(Event::Damaged(fault)) => eprintln!("skipped: {fault}"),
//!             Step::Event(_) => {}
//!             Step::Done => return Ok(()),
//!             Step::Need(range) => unreachable!("all of it was given, yet {range:?} is needed"),
//!         }
//!     }
//! }
//! # assert!(list(b"RIFF\0\0\0\0WAVE").is_err());
//! ```
//!
//! The `list_mp4` example does the same for a file that is read a piece at a time.
//!
//! Nothing is passed over in silence. An atom this crate does not interpret is reported with its
//! place in the file, and so is a fault that spoils one track or some samples but not the rest.
//!
//! Times are as stored: a track's clock and edit list are in [`Track::timing`], and nothing has been
//! applied to its packets.
//!
//! # Uncompressed sound
//!
//! There a sample is one audio frame of a few bytes. A packet has up to 1024 of them, as in ffmpeg. Old
//! `QuickTime` files may say that they come in packets of some other length, which are then kept.
//!
//! # Limits
//!
//! - It reads and does not write.
//! - `sidx`, `mfra` and metadata such as `udta` are reported but not read. Nor are sample groups,
//!   so [`preroll`](media_types::Track::preroll) stays 0 even where a file gives it.
//! - Samples in another file are left out. The entry says so with [`Entry::external`].
//! - Times and flags that a damaged table would have given are left out: a packet then has no
//!   presentation time, or does not say that decoding can start there.
//! - Up to 7 zero bytes at the end of an atom that holds others are ignored. `QuickTime` puts 4 there.
//! - Text that is not UTF-8 has the bad bytes replaced by U+FFFD.
//! - ISO/IEC 14496-12, which defines MP4, is not free to read. `standards.toml` lists what this
//!   crate was written from instead.

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

mod code;
mod entry;
mod error;
mod field;
mod fragment;
mod layout;
mod movie;
mod reader;
mod samples;
mod tables;
mod track;

pub use code::{Atom, Code};
pub use entry::{Audio, Entry, Video};
pub use error::{Error, ErrorKind};
pub use movie::{FileType, Movie};
pub use reader::{Event, Reader, Step};
pub use samples::{Packets, Samples};
pub use track::{Language, Track};
