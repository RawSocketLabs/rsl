//! **media-ogg** — reads and writes Ogg pages (RFC 3533), doing no I/O itself.
//!
//! Ogg keeps the packets of one or more streams, one for each track. It knows nothing of what is in them: the first
//! packet of a stream tells the codec, and only that tells how long a packet lasts. Opus, Vorbis, FLAC, Speex and
//! Theora come in such files.
//!
//! A [`Reader`] says which bytes of the file it needs, and gives the pages in the order of the file, each with the
//! packets that end on it. A packet is a [`Payload`]: where its bytes are, in more than one piece if it goes over from
//! one page to the next.
//!
//! ```
//! use media_ogg::{Error, Event, Reader, Step};
//!
//! /// All packets of the first stream.
//! fn packets(file: &[u8]) -> Result<Vec<Vec<u8>>, Error> {
//!     let mut reader = Reader::new(file.len() as u64);
//!     let mut packets = Vec::new();
//!     // With the whole file at hand it never needs more. `examples/list_ogg.rs` reads only what it asks for.
//!     while let Step::Event(event) = reader.read(0, file)? {
//!         match event {
//!             Event::Page(page) if page.stream == 0 => {
//!                 for packet in &page.packets {
//!                     let pieces = packet.ranges().map(|piece| &file[piece.start as usize..piece.end as usize]);
//!                     packets.push(pieces.collect::<Vec<_>>().concat());
//!                 }
//!             }
//!             // The streams of the next file count from 0 again.
//!             Event::NextFile { .. } => break,
//!             _ => {}
//!         }
//!     }
//!     Ok(packets)
//! }
//!
//! let file = b"OggS\0\x02\0\0\0\0\0\0\0\0\x07\0\0\0\0\0\0\0\x0DE\xAA!\x01\x05first\
//!     OggS\0\x04\xC0\x03\0\0\0\0\0\0\x07\0\0\0\x01\0\0\0\xFC\x0BtX\x02\x06\x05secondthird";
//! assert_eq!(packets(file)?, [&b"first"[..], b"second", b"third"]);
//! # Ok::<(), Error>(())
//! ```
//!
//! # When a packet plays
//!
//! Only pages have times, not packets. A page's [`position`](Page::position) says when the last packet that ends on it
//! is over, and the codec says how to read that: for Opus it is a count of samples, 48,000 a second. The caller has to
//! work out the rest from how long each packet lasts.
//!
//! No page says how long a stream is. Where it ends is the position of its last page, which [`Reader::ends`] finds in
//! the last part of a file, without all that is before. Where it starts has to be subtracted from that, as a part of a
//! live stream does not start at zero: that is the position of the first page with sound, less how long the packets last
//! that end on it. An Opus stream also begins with some sound that is not to be played, and that counts in positions.
//!
//! # Damage
//!
//! Each page has a checksum, and one that is wrong is passed over, as its sizes may be, too. The reader then looks for
//! the next page, and says what it could not use ([`Event::Skipped`]). Every byte of the file is in a page or in there.
//! The next page of the stream says that some are missing before it ([`Page::is_after_gap`]), and whether a packet was
//! lost that is partly there ([`Page::is_after_broken`]).
//!
//! # Files one after the other
//!
//! Two Ogg files make a new one if one is put behind the other, and internet radio does so for each song. The reader
//! says where the next one starts ([`Event::NextFile`]).
//!
//! # Writing pages
//!
//! A [`Writer`] takes one page of complete packets at a time. Use one per stream, writing all
//! identification pages before any other headers and all headers before any data. The caller
//! chooses granule positions and page boundaries. The reader accepts continued packets, but
//! the writer requires each packet to fit on one page.
//!
//! Neither interprets the contents of a packet, including Skeleton metadata.
//!
//! [`Payload`]: media_types::Payload

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod error;
mod header;
mod page;
mod reader;

pub use error::{Error, ErrorKind};
pub use header::writer::{WriteError, Writer};
pub use page::{End, Page, Reason, Skipped, Stream};
pub use reader::{Event, Reader, Step};
