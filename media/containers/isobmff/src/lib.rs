//! **media-isobmff** — reads MP4 and `QuickTime` files, fragmented ones included, and writes new
//! ones of both kinds, doing no I/O itself.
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
//! # Writing
//!
//! An [`Index`] takes the packets of a new file, or only those of a cut, and gives the start of the
//! file and which bytes of the source go after it. So the frames themselves are never handed over.
//!
//! ```
//! use media_isobmff::{
//!     FileType, Index, Movie, Plan, Preface, Samples, Track, TrackPreface, WriteError,
//! };
//!
//! /// Plans a file with this one track. `moov` is the bytes of `movie.atom`.
//! fn extract(
//!     file_type: Option<&FileType>,
//!     movie: &Movie,
//!     moov: &[u8],
//!     track: &Track,
//!     samples: &[Samples],
//! ) -> Result<Plan, WriteError> {
//!     let preface = Preface::copied(file_type, movie, moov)?;
//!     let mut index = Index::new(preface, vec![TrackPreface::copied(track, movie, moov)?])?;
//!     for packet in samples.iter().flat_map(Samples::packets) {
//!         index.add(0, &packet)?;
//!     }
//!     index.finish()
//! }
//! ```
//!
//! The `remux_mp4` example does it for whole files. What the source had fragments for is made into
//! plain tables, so the result plays anywhere.
//!
//! A program that takes video a few seconds at a time, such as a browser, needs fragments instead. For
//! those, make the index with [`Index::fragmented`], and call [`Index::start_fragment`] before the key
//! frames that playing is to be able to start at. `sidx` then says where they are and when
//! they are shown, several together if there are too many. It goes by the first track with pictures, or the first
//! of all if none has any, and is left out if that has no packets.
//!
//! A track from some other kind of file is described with a [`NewTrack`], and the file it goes into with
//! [`Preface::new`]. The rest is the same.
//!
//! A packet that MP4 can't store as it is, is refused with a [`WriteError`]. What had to be left out or
//! moved is in [`Plan::left_out`] and [`Plan::gaps`]. Atoms outside `moov` are for the caller to copy,
//! after the frames, or to report. So are those in fragments, from [`Samples::other`].
//!
//! # Reading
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
//! [`Entry::pcm`] says how the values themselves are stored.
//!
//! # Limits
//!
//! - Encrypted tracks are not written, nor is sound that `QuickTime` stores in groups of samples, such as
//!   `ima4`.
//! - A file with fragments can have one edit that plays in each track, and before it an empty one. Its
//!   fragments can't be written one by one as packets arrive: like any other file, it is worked out as a whole.
//! - A track in fragments can start later than others, and the length of its media is then stated without that
//!   wait. But ffmpeg, and Chrome if it opens such a file directly, count it as part of the length.
//! - A [`NewTrack`] is video or sound and has one setup. Subtitles can only be copied from another file.
//!   It can't go into a `QuickTime` file, whose atoms have another form, nor be uncompressed sound of more
//!   than 65,535 Hz, or Dolby `TrueHD`.
//! - What is kept in `moov` is not checked against the new file. Chapters in `udta` and the gapless
//!   playback times of iTunes are about the whole source, so after a cut they are wrong. Items
//!   of a `meta` atom in `moov` may point to places in the source.
//! - `moov` can have up to 256 MiB, both to read and to write.
//! - `sidx`, `mfra` and metadata such as `udta` are reported when read, but not interpreted. Nor are sample groups,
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
mod encode;
mod entry;
mod error;
mod field;
mod fragment;
mod index;
mod lane;
mod language;
mod layout;
mod moof;
mod movie;
mod new_track;
mod part;
mod preface;
mod reader;
mod samples;
mod tables;
mod timeline;
mod track;

pub use code::{Atom, Code};
pub use entry::{Audio, Entry, Video};
pub use error::{Error, ErrorKind, WriteError};
pub use index::{Gap, Index, Piece, Plan};
pub use media_types::{Segment, Segments};
pub use movie::{FileType, Movie};
pub use new_track::{NewEntry, NewTrack};
pub use preface::{Preface, TrackPreface};
pub use reader::{Event, Reader, Step};
pub use samples::{Packets, Samples, Stretch};
pub use track::{Language, Track};
