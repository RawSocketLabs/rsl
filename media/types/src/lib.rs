//! **media-types** — packets and track timing, as a container stored them.
//!
//! A [`Packet`] keeps the times written in the file. What changes their meaning (edits, decoder
//! delay, rounding) stays on its [`Track`], and an exact time is worked out only when asked for.
//!
//! Every time is a whole number of ticks of the track's [`Clock`]. MP4 already works that way.
//! Matroska uses nanoseconds, because its codec delay and padding are finer than its block
//! timestamps; [`Track::grain`] records how coarse those timestamps are.
//!
//! ```
//! use media_types::{Clock, Grid, Track};
//!
//! // Three frames of 29.97 fps video, as Matroska stores them: rounded to a millisecond.
//! let mut track = Track::new(Clock::NANOSECONDS);
//! track.grain = 1_000_000;
//! let stored = [0, 33_000_000, 67_000_000];
//!
//! let ntsc = Grid::new(Clock::per_second(30_000), 1001);
//! assert_eq!(ntsc.snap(&track, 0, &stored), Some(vec![0, 1001, 2002]));
//!
//! // They are not 25 fps, so that grid is refused.
//! let pal = Grid::new(Clock::per_second(25), 1);
//! assert_eq!(pal.snap(&track, 0, &stored), None);
//! ```
//!
//! [`Segments`] keeps byte ranges and cumulative end times in their original clock.
//! [`Pcm`] says how the values of uncompressed sound are stored, whatever a container calls it.

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

mod clock;
mod packet;
mod pcm;
mod segment;
mod timing;
mod track;

pub use clock::{Clock, Span};
pub use packet::{Discard, Packet, Payload};
pub use pcm::{Pcm, Values};
pub use segment::{Segment, Segments};
pub use timing::{DecodeTimes, Grid};
pub use track::{Edit, Packing, Track};
