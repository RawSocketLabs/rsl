//! Write an [HLS](https://www.rfc-editor.org/rfc/rfc8216) media playlist for
//! a finished presentation in a single fragmented MP4. The playlist names
//! the file next to it and identifies each part by its byte range.
//!
//! ```
//! use core::time::Duration;
//! use hls::{Segment, Vod};
//!
//! let segments = [Segment {
//!     bytes: 900..2700,
//!     duration: Duration::from_millis(1500),
//! }];
//! let playlist = Vod::new("media.mp4", 0..820, &segments)?;
//! assert_eq!(playlist.target_duration, 2);
//! assert!(playlist.to_string().contains("#EXT-X-BYTERANGE:1800@900\nmedia.mp4\n"));
//! # Ok::<(), hls::Error>(())
//! ```
//!
//! The caller supplies the timing and byte ranges. No files, clocks,
//! allocation or network access are needed to format the text.

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

use core::fmt;
use core::ops::Range;
use core::time::Duration;

/// One playable interval in a fragmented MP4, possibly several fragments.
//~ models rfc8216#3.3
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    /// File offsets from the first byte through the last, end excluded.
    pub bytes: Range<u64>,

    /// Playback time. Round consecutive boundaries before subtracting to
    /// avoid accumulating rounding error across the playlist.
    pub duration: Duration,
}

/// An on-demand media playlist. [`Self::new`] checks all values and sets
/// the target duration. Formatting uses the fields as given, so edits to
/// them after construction can produce a nonconforming playlist.
//~ models rfc8216#4.3.3
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vod<'a> {
    /// Relative URI used in both the map and the segment lines.
    pub file: &'a str,

    /// Byte range of the initialization section, end excluded.
    pub initialization: Range<u64>,

    /// Media segments in presentation order.
    pub segments: &'a [Segment],

    /// Maximum segment duration in whole seconds, rounded up.
    pub target_duration: u64,

    /// Set only when every sample can be decoded without other segments.
    pub independent: bool,
}

/// The first problem found when planning a playlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The file name is not a single unreserved URI component.
    FileName,

    /// The initialization section has no bytes.
    Initialization,

    /// No playable segment was supplied.
    Empty,

    /// The segment at this zero-based index is empty, overlaps earlier
    /// bytes or precedes them in the file.
    ByteRange(usize),

    /// The segment at this zero-based index has zero duration or needs
    /// more than 64 bits for the target duration.
    Duration(usize),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FileName => {
                f.write_str("expected one file name using ASCII letters, digits and -._~")
            }
            Self::Initialization => f.write_str("the initialization section is empty"),
            Self::Empty => f.write_str("the playlist needs at least one segment"),
            Self::ByteRange(i) => write!(f, "empty or out-of-order byte range in segment {i}"),
            Self::Duration(i) => write!(f, "zero or excessive duration in segment {i}"),
        }
    }
}

impl core::error::Error for Error {}

impl<'a> Vod<'a> {
    /// Name a file in the playlist directory. Use ASCII letters, digits
    /// and `-._~`. The initialization section and segments must follow one
    /// another in file order. They may leave gaps, for example for `sidx`.
    ///
    /// The caller verifies the contents of each range, including the
    /// initialization requirements of RFC 8216 section 3.3. No independence
    /// between segments is assumed.
    ///
    /// # Errors
    ///
    /// Rejects an empty name, `.`, `..`, unsupported characters, an empty
    /// playlist, empty or out-of-order ranges, zero durations and durations
    /// whose ceiling in seconds exceeds `u64::MAX`.
    //~ models rfc8216#4.3.3.1
    pub fn new(
        file: &'a str,
        initialization: Range<u64>,
        segments: &'a [Segment],
    ) -> Result<Self, Error> {
        let allowed = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~');
        if matches!(file, "" | "." | "..") || !file.bytes().all(allowed) {
            return Err(Error::FileName);
        }
        if initialization.is_empty() {
            return Err(Error::Initialization);
        }
        if segments.is_empty() {
            return Err(Error::Empty);
        }
        let mut end = initialization.end;
        let mut target_duration = 0;
        for (i, segment) in segments.iter().enumerate() {
            if segment.bytes.is_empty() || segment.bytes.start < end {
                return Err(Error::ByteRange(i));
            }
            end = segment.bytes.end;
            let duration = segment.duration;
            let seconds = duration
                .as_secs()
                .checked_add(u64::from(duration.subsec_nanos() != 0))
                .filter(|&n| n != 0)
                .ok_or(Error::Duration(i))?;
            target_duration = target_duration.max(seconds);
        }
        Ok(Self {
            file,
            initialization,
            segments,
            target_duration,
            independent: false,
        })
    }
}

impl fmt::Display for Vod<'_> {
    //~ models rfc8216#4.3.2.1
    //~ models rfc8216#4.3.2.2
    //~ models rfc8216#4.3.2.5
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Version 6 permits EXT-X-MAP outside an I-frame playlist.
        writeln!(f, "#EXTM3U")?;
        writeln!(f, "#EXT-X-VERSION:6")?;
        writeln!(f, "#EXT-X-TARGETDURATION:{}", self.target_duration)?;
        writeln!(f, "#EXT-X-PLAYLIST-TYPE:VOD")?;
        if self.independent {
            writeln!(f, "#EXT-X-INDEPENDENT-SEGMENTS")?;
        }
        let init = &self.initialization;
        writeln!(
            f,
            "#EXT-X-MAP:URI=\"{}\",BYTERANGE=\"{}@{}\"",
            self.file,
            init.end.saturating_sub(init.start),
            init.start
        )?;
        for part in self.segments {
            let time = part.duration;
            let range = &part.bytes;
            writeln!(f, "#EXTINF:{}.{:09},", time.as_secs(), time.subsec_nanos())?;
            writeln!(
                f,
                "#EXT-X-BYTERANGE:{}@{}",
                range.end.saturating_sub(range.start),
                range.start
            )?;
            writeln!(f, "{}", self.file)?;
        }
        writeln!(f, "#EXT-X-ENDLIST")
    }
}
