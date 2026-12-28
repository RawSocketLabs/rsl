//! **media-wav** — reads and writes WAV files, doing no I/O itself.
//!
//! # Reading
//!
//! A [`Reader`] says which bytes of the file it needs, and tells what is in them: what the samples are, where they are,
//! and what else there is. It never asks for the samples themselves.
//!
//! ```
//! use media_types::{Pcm, Values};
//! use media_wav::{Error, Event, Reader, Step};
//!
//! /// How the samples of a file are stored, and all bytes of them.
//! fn samples(file: &[u8]) -> Result<(Option<Pcm>, &[u8]), Error> {
//!     let mut reader = Reader::new(file.len() as u64);
//!     let (mut pcm, mut samples) = (None, &[][..]);
//!     // With the whole file at hand it never needs more. `examples/list_wav.rs` reads only what it asks for.
//!     while let Step::Event(event) = reader.read(0, file)? {
//!         match event {
//!             Event::Format(format) => pcm = format.pcm(),
//!             Event::Data(data) => samples = &file[data.body.start as usize..data.body.end as usize],
//!             _ => {}
//!         }
//!     }
//!     Ok((pcm, samples))
//! }
//!
//! let file = b"RIFF\x28\0\0\0WAVE\
//!     fmt \x10\0\0\0\x01\0\x01\0\x40\x1F\0\0\x80\x3E\0\0\x02\0\x10\0\
//!     data\x04\0\0\0\x01\0\xFF\xFF";
//! let (pcm, samples) = samples(file)?;
//! assert_eq!(pcm, Pcm::new(Values::Signed, 16, false));
//! assert_eq!(samples, [1, 0, 0xFF, 0xFF]);
//! # Ok::<(), Error>(())
//! ```
//!
//! Many WAV files are wrong about their own size, and most programs play them all the same. So does this crate, but it
//! says so where that concerns the samples:
//!
//! - A program that writes into a pipe can't know how much will come, and one that is stopped can't note how much came.
//!   Such files state 0, or one of a few sizes close to 2 or 4 GiB. All up to the end of the file counts as
//!   samples then ([`DataLength::Open`]), unless the file shows that the size is true.
//! - A plain WAV file of more than 4 GiB states what is left of its size in 32 bits ([`DataLength::Wrapped`]).
//! - A file that was cut off has fewer samples than it states ([`DataLength::Short`]).
//! - A chunk of an odd size needs a byte after it that some programs forget ([`ErrorKind::Unpadded`]).
//! - Something that is no part of a WAV file can come after it, such as tags of MP3 files ([`Event::Trailing`]).
//!
//! It does not say so if only the size of the whole file is wrong, as that is common and does no harm.
//!
//! What it does not read: the contents of any chunk but `fmt ` and `ds64`, files with the highest byte first (`RIFX`),
//! Sony's Wave64, samples in more than one part (`wavl`), and RF64 files where any chunk but `data` has more than 4 GiB.
//!
//! # Writing
//!
//! A [`Layout`] knows all of a file but the sound: how it starts, how it ends and how long it is. It
//! needs to be told how many samples there will be, and then nothing has to be written over later, so
//! a file can go into a pipe.
//!
//! ```
//! use media_wav::{Format, Layout, WriteError};
//!
//! /// A WAV file of CD quality with these samples.
//! fn wav(left: &[i32], right: &[i32]) -> Result<Vec<u8>, WriteError> {
//!     let format = Format { rate: 44_100, channels: 2, bits: 16, speakers: None };
//!     let layout = Layout::new(format, left.len() as u64)?;
//!     let mut file = layout.start();
//!     // This can be done in as many parts as you like.
//!     layout.put([left, right], &mut file)?;
//!     file.extend(layout.end());
//!     Ok(file)
//! }
//!
//! let file = wav(&[0, 1000, -1000], &[0, 32_767, -32_768])?;
//! assert_eq!(file.len(), 44 + 3 * 2 * 2);
//! assert!(wav(&[32_768], &[0]).is_err());
//! # Ok::<(), WriteError>(())
//! ```
//!
//! ## Which kind of WAV
//!
//! There are a few ways to write one. It uses the oldest that says clearly what the file holds, as more
//! programs read that:
//!
//! - The plain header of 44 bytes says what mono and stereo of 8 or 16 bits is.
//! - All else has the longer header that Microsoft calls [`WAVEFORMATEXTENSIBLE`]. It states which speaker each
//!   channel is for, and tells how many bits count from how many are stored, which the plain one leaves open.
//! - A plain WAV file ends at 4 GiB. A longer one is RF64 (EBU Tech 3306), the same but for sizes of 64
//!   bits. Its successor BW64 (ITU-R BS.2088) has no place for the speakers in the header.
//!
//! ## Samples
//!
//! They come as whole numbers, each channel by itself. One that does not fit its size is an error and
//! never wraps around. Samples that do not fill whole bytes are moved up until they do, as WAV asks for,
//! so 12 bits play as loud as 16.
//!
//! [`WAVEFORMATEXTENSIBLE`]: https://learn.microsoft.com/en-us/windows/win32/api/mmreg/ns-mmreg-waveformatextensible

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod chunk;
mod error;
mod format;
mod format_chunk;
mod layout;
mod reader;

pub use chunk::{Chunk, Code, DataChunk, DataLength, Signature};
pub use error::{Error, ErrorKind, WriteError};
pub use format::Format;
pub use format_chunk::{Extension, FormatChunk};
pub use layout::Layout;
pub use reader::{Event, Reader, Step};
