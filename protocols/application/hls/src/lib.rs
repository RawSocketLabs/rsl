//! Write an [HLS](https://www.rfc-editor.org/rfc/rfc8216) media playlist for
//! a finished presentation in a fragmented MP4 or MPEG transport stream.
//! The playlist names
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

/// One playable interval in a fragmented MP4 or MPEG transport stream.
//~ models rfc8216#3.3
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    /// File offsets from the first byte through the last, end excluded.
    pub bytes: Range<u64>,

    /// Playback time. Round consecutive boundaries before subtracting to
    /// avoid accumulating rounding error across the playlist.
    pub duration: Duration,
}

/// A fragmented MP4 on-demand playlist. [`Self::new`] checks all values and sets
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

/// A version 4 on-demand playlist for a single MPEG transport stream.
/// Use [`Vod::mpeg_ts`] to check the file name, ranges and timing.
/// Formatting uses these fields as given, including any later edits.
//~ models rfc8216#3.2
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransportVod<'a> {
    /// Relative URI used in all segment lines.
    pub file: &'a str,

    /// Packet ranges in presentation order, each with its own PAT and PMT.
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

    /// Too few packets for tables and media, or a partial 188-byte packet.
    TransportSize(usize),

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
            Self::TransportSize(i) => write!(
                f,
                "segment {i} needs at least three whole 188-byte transport packets"
            ),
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
        let target_duration = Self::check(file, Some(&initialization), segments)?;
        Ok(Self {
            file,
            initialization,
            segments,
            target_duration,
            independent: false,
        })
    }

    /// Format byte ranges in one MPEG transport stream without a separate map.
    ///
    /// Each range must include a PAT and a PMT for a single program, preferably
    /// as its first two packets. The caller checks that each range starts on a
    /// packet boundary, that the tables are valid and that counters and timestamps
    /// continue across ranges. A resource may have a prefix before its first packet.
    ///
    /// ```
    /// use core::time::Duration;
    /// use hls::{Segment, Vod};
    /// let segments = [Segment { bytes: 0..1880, duration: Duration::from_secs(2) }];
    /// let playlist = Vod::mpeg_ts("media.ts", &segments)?;
    /// assert!(playlist.to_string().contains("#EXT-X-BYTERANGE:1880@0\nmedia.ts\n"));
    /// # Ok::<(), hls::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// As for [`Self::new`] without the initialization section. Each range
    /// must also contain at least three complete 188-byte packets.
    //~ models rfc8216#3.2
    pub fn mpeg_ts(file: &'a str, segments: &'a [Segment]) -> Result<TransportVod<'a>, Error> {
        let target_duration = Self::check(file, None, segments)?;
        Ok(TransportVod {
            file,
            segments,
            target_duration,
            independent: false,
        })
    }

    fn check(
        file: &str,
        initialization: Option<&Range<u64>>,
        segments: &[Segment],
    ) -> Result<u64, Error> {
        let allowed = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~');
        if matches!(file, "" | "." | "..") || !file.bytes().all(allowed) {
            return Err(Error::FileName);
        }
        if initialization.is_some_and(Range::is_empty) {
            return Err(Error::Initialization);
        }
        if segments.is_empty() {
            return Err(Error::Empty);
        }
        let mut end = initialization.map_or(0, |init| init.end);
        let mut target_duration = 0;
        for (i, segment) in segments.iter().enumerate() {
            if segment.bytes.is_empty() || segment.bytes.start < end {
                return Err(Error::ByteRange(i));
            }
            let bytes = segment.bytes.end - segment.bytes.start;
            if initialization.is_none() && (bytes < 3 * 188 || bytes % 188 != 0) {
                return Err(Error::TransportSize(i));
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
        Ok(target_duration)
    }
}

impl fmt::Display for Vod<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        playlist(
            f,
            self.file,
            Some(&self.initialization),
            self.segments,
            self.target_duration,
            self.independent,
        )
    }
}

impl fmt::Display for TransportVod<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        playlist(
            f,
            self.file,
            None,
            self.segments,
            self.target_duration,
            self.independent,
        )
    }
}

/// Version 4 allows byte ranges. Version 6 allows a map outside an I-frame playlist.
//~ models rfc8216#7
//~ models rfc8216#4.3.2.1
//~ models rfc8216#4.3.2.2
//~ models rfc8216#4.3.2.5
fn playlist(
    f: &mut fmt::Formatter<'_>,
    file: &str,
    initialization: Option<&Range<u64>>,
    segments: &[Segment],
    target_duration: u64,
    independent: bool,
) -> fmt::Result {
    let version = if initialization.is_some() { 6 } else { 4 };
    writeln!(f, "#EXTM3U")?;
    writeln!(f, "#EXT-X-VERSION:{version}")?;
    writeln!(f, "#EXT-X-TARGETDURATION:{target_duration}")?;
    writeln!(f, "#EXT-X-PLAYLIST-TYPE:VOD")?;
    if independent {
        writeln!(f, "#EXT-X-INDEPENDENT-SEGMENTS")?;
    }
    if let Some(init) = initialization {
        writeln!(
            f,
            "#EXT-X-MAP:URI=\"{file}\",BYTERANGE=\"{}@{}\"",
            init.end.saturating_sub(init.start),
            init.start
        )?;
    }
    for part in segments {
        let time = part.duration;
        let range = &part.bytes;
        writeln!(f, "#EXTINF:{}.{:09},", time.as_secs(), time.subsec_nanos())?;
        writeln!(
            f,
            "#EXT-X-BYTERANGE:{}@{}",
            range.end.saturating_sub(range.start),
            range.start
        )?;
        writeln!(f, "{file}")?;
    }
    writeln!(f, "#EXT-X-ENDLIST")
}
