//! **media-wav** — writes WAV files, doing no I/O itself.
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
//! # Which kind of WAV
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
//! # Samples
//!
//! They come as whole numbers, each channel by itself. One that does not fit its size is an error and
//! never wraps around. Samples that do not fill whole bytes are moved up until they do, as WAV asks for,
//! so 12 bits play as loud as 16.
//!
//! [`WAVEFORMATEXTENSIBLE`]: https://learn.microsoft.com/en-us/windows/win32/api/mmreg/ns-mmreg-waveformatextensible

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod error;
mod format;
mod layout;

pub use error::WriteError;
pub use format::Format;
pub use layout::Layout;
