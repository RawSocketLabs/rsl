//! **media-matroska** — reads Matroska and `WebM` files (RFC 9559) and makes new ones from their blocks
//! or from frames of other files, doing no I/O itself.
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
//! # Writing
//!
//! An [`Index`] works out a new file from elements of another: some tracks, or all of it with a new
//! index. Blocks go in as they are stored, at the times given for them. The [`Plan`] it makes says which
//! bytes are new and which to copy, so no frame is ever read to make it.
//!
//! ```
//! use media_matroska::{Entry, Event, Index, Preface};
//!
//! /// Copies one track, given a whole file and what was read from it.
//! fn only(track: u32, file: &[u8], events: &[Event]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
//!     let bytes = |element: &media_matroska::Element| {
//!         let range = element.range();
//!         &file[range.start as usize..range.end as usize]
//!     };
//!     let (mut header, mut info, mut entry) = (None, None, None);
//!     for event in events {
//!         match event {
//!             Event::Header(found) => header = Some(bytes(&found.element)),
//!             Event::Info(found) => info = Some(bytes(&found.element)),
//!             Event::Track(found) if found.index == track => entry = Some(bytes(&found.element)),
//!             _ => {}
//!         }
//!     }
//!     let preface = Preface::copied(header.ok_or("no header")?, info.ok_or("no info")?, "only 1.0")?;
//!     let entry = Entry::copied(entry.ok_or("no such track")?)?;
//!     let mut index = Index::new(preface.unlinked(), vec![entry])?;
//!     for event in events {
//!         if let Event::Block(block) = event {
//!             if let (true, Some(pts)) = (block.track == track, block.pts) {
//!                 index.add(0, pts, block)?;
//!             }
//!         }
//!     }
//!     let plan = index.finish();
//!     let (mut out, mut new) = (Vec::new(), &plan.bytes[..]);
//!     for piece in &plan.pieces {
//!         let (first, rest) = new.split_at(piece.new);
//!         out.extend(first);
//!         out.extend(&file[piece.source.start as usize..piece.source.end as usize]);
//!         new = rest;
//!     }
//!     Ok(out)
//! }
//! # use media_matroska::{Reader, Step};
//! # fn read(file: &[u8]) -> Vec<Event> {
//! #     let (mut reader, mut events) = (Reader::new(), Vec::new());
//! #     reader.set_len(file.len() as u64);
//! #     while let Step::Event(event) = reader.read(0, file).unwrap() {
//! #         events.push(event);
//! #     }
//! #     events
//! # }
//! # let file = [
//! #     &b"\x1A\x45\xDF\xA3\x87\x42\x82\x84webm"[..],
//! #     b"\x18\x53\x80\x67\xBB",
//! #     b"\x15\x49\xA9\x66\x80",
//! #     b"\x16\x54\xAE\x6B\x98",
//! #     b"\xAE\x8A\xD7\x81\x01\x83\x81\x02\x86\x82A1",
//! #     b"\xAE\x8A\xD7\x81\x02\x83\x81\x02\x86\x82A2",
//! #     b"\x1F\x43\xB6\x75\x94\xE7\x82\x03\xE8",
//! #     b"\xA3\x86\x81\x00\x00\x80hi\xA3\x86\x82\x00\x07\x80yo",
//! # ]
//! # .concat();
//! # let made = only(1, &file, &read(&file)).unwrap();
//! # let events = read(&made);
//! # let tracks = events.iter().filter(|event| matches!(event, Event::Track(_)));
//! # assert_eq!(tracks.count(), 1);
//! # let blocks: Vec<_> = events.iter().filter_map(|event| match event {
//! #     Event::Block(block) => Some((block.track, block.pts)),
//! #     _ => None,
//! # }).collect();
//! # assert_eq!(blocks, [(0, Some(1_007_000_000))]);
//! ```
//!
//! A [`Writer`] does the same a block at a time, for a file whose end is not known yet or that comes from
//! several others. It is given the blocks' bytes, and its index goes last. The `copy` example uses it to copy
//! whole files, the rest of what is in them included, and works on ones too large for memory.
//!
//! Frames from some other kind of file, such as MP4, go in with [`Index::add_packet`]. [`Preface::new`] starts
//! the new file, and a [`NewTrack`] describes each track. The codec's setup data has to be in the form that
//! Matroska gives it, which this crate does not check, for it knows no codecs.
//!
//! ```
//! use media_matroska::{DocType, Entry, Index, Kind, NewTrack, Preface, Video};
//! use media_types::{Packet, Payload};
//!
//! let mut track = NewTrack::new(1, Kind::Video, "V_AV1");
//! track.video = Some(Video::new(1920, 1080));
//! let preface = Preface::new(DocType::Matroska, "make 1.0");
//! let mut index = Index::new(preface, vec![Entry::new(&track)?])?;
//!
//! // The frame is 5000 bytes long, 48 bytes into the source, and shown after a second.
//! let mut packet = Packet::new(0, Payload::contiguous(48, 5000).unwrap());
//! packet.pts = Some(1_000_000_000);
//! packet.key = true;
//! index.add_packet(&packet)?;
//! let plan = index.finish();
//! # assert_eq!(plan.pieces[0].source, 48..5048);
//! # Ok::<(), media_matroska::WriteError>(())
//! ```
//!
//! # Limits
//!
//! - `CRC-32` elements are reported but not checked or written, and Cues are reported but not read.
//! - An [`Index`] and a [`Writer`] take blocks of another file only if it has the same
//!   [`timestamp_scale`](Info::timestamp_scale). Only an [`Index`] takes frames that were not in a block.
//! - Frames are not put together in laces.
//! - Text that is not UTF-8 has the bad bytes replaced by U+FFFD.
//! - EBML is read by hand instead of with `bitsandbytes`: an element is two integers of varying
//!   width, and everything inside is chosen by ID, in any order.

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

mod block;
mod ebml;
mod encode;
mod error;
mod gone;
mod index;
mod info;
mod layout;
mod listed;
mod moved;
mod new_track;
mod pieces;
mod preface;
mod reader;
mod track;
mod video;
mod writer;

pub use block::Block;
pub use ebml::{Element, Id};
pub use error::{Error, ErrorKind, WriteError};
pub use gone::{Gone, PassedTags};
pub use index::{Index, Plan};
pub use info::{Header, Info, Segment};
pub use new_track::NewTrack;
pub use pieces::Piece;
pub use preface::{DocType, Entry, Preface};
pub use reader::{Event, Reader, Step};
pub use track::{Addition, Audio, Kind, Language, Track};
pub use video::{
    Color, ColorRange, Crop, Display, Gamut, Luminance, Projection, Shape, Siting, Unit, Video,
};
pub use writer::{Finished, Patch, Target, Writer};
