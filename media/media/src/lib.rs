//! **media** — opens media files and says what is in them, whichever container they use.
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # std::env::set_current_dir("tests/clips")?;
//! let talk = media::open("talk.mp4")?;
//! for track in talk.tracks() {
//!     println!("{}: {}", track.index, track.kind);
//! }
//!
//! // Or all of it at once, for people to read.
//! print!("{talk}");
//! # let text = talk.to_string();
//! # let expected = "\
//! # talk.mp4  MP4  0:02.002  13.8 kB  55 kb/s
//! #   0  video  H.264  160x90, 29.97 fps    0:02.002
//! #   1  audio  AAC    48000 Hz, 1 channel  0:02.000  eng
//! # not read: udta at byte 13693
//! # ";
//! # assert_eq!(text, expected);
//! # Ok(())
//! # }
//! ```
//!
//! That prints:
//!
//! ```text
//! talk.mp4  MP4  0:02.002  13.8 kB  55 kb/s
//!   0  video  H.264  160x90, 29.97 fps    0:02.002
//!   1  audio  AAC    48000 Hz, 1 channel  0:02.000  eng
//! not read: udta at byte 13693
//! ```
//!
//! # Three levels of detail
//!
//! - [`Source`] and its [`Track`]s describe every container in the same terms. Where a file claims
//!   something that was not checked, such as how long it lasts, the type says so: see [`Length`]
//!   and [`FrameRate`].
//! - [`Source::notes`] and [`Source::coverage`] say what is damaged, what was not read, and how far
//!   reading got. A damaged file still opens if its tracks can be listed.
//! - [`Source::stored`] has everything as the container stores it: edit lists, codec setup, where each
//!   thing is in the file, and, for MP4, the packets.
//!
//! # Limits
//!
//! - It reads files, not pipes, and does not write any yet.
//! - Opening a Matroska or `WebM` file reads up to its first frame and no further. So the lengths and
//!   frame rates are those the file declares, and tags after the frames are not seen.
//! - Titles and other metadata of MP4 files are not read.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod codec;
mod error;
mod input;
mod matroska;
mod mp4;
mod note;
mod show;
mod source;
mod track;

pub use codec::Codec;
pub use error::{Error, ErrorKind};
pub use matroska::Matroska;
pub use media_isobmff;
pub use media_matroska;
pub use media_types;
pub use mp4::Mp4;
pub use note::{Coverage, Fault, Note};
pub use show::Plain;
pub use source::{Format, Source, Stored, open};
pub use track::{FrameRate, Kind, Length, Moment, Picture, Setup, Sound, Track};
