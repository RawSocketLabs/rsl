//! A static MPEG-DASH presentation for one progressive AVC video track.
//!
//! Serve the MPD beside `init.mp4` and the media segments `1.m4s`,
//! `2.m4s` and so on. The [ISO BMFF live profile](https://dashif.org/docs/DASH-IF-IOP-v4.3.pdf)
//! permits numbered segments in a finished, static presentation (§3.2.2.2).
//!
//! ```
//! use dash::{Avc, Segment, Vod};
//!
//! let video = Avc { profile: [100, 0, 21], width: 160, height: 90, frame_ticks: 1001 };
//! let parts = [
//!     Segment { duration: 30_030, bytes: 3203 },
//!     Segment { duration: 30_030, bytes: 3239 },
//! ];
//! let mpd = Vod::new(video, 30_000, 2002, &parts)?;
//! assert_eq!(mpd.duration.as_millis(), 2002);
//! assert!(mpd.to_string().contains(r#"<S t="2002" d="30030" r="1"/>"#));
//! # Ok::<(), dash::Error>(())
//! ```
//!
//! The caller supplies the segment boundaries and verifies the media.
//! No file access, network access, heap or floating point is needed.

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

use core::fmt;
use core::time::Duration;

/// A progressive, square-pixel `avc1` representation at a constant frame rate.
//~ models dash-if-iop#3.2.4
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Avc {
    /// Profile, constraint flags and level from the AVC configuration record.
    pub profile: [u8; 3],

    /// Visible width after codec cropping, in samples.
    pub width: u32,

    /// Visible height after codec cropping, in samples.
    pub height: u32,

    /// Duration of each picture in ticks of the segment timeline.
    pub frame_ticks: u32,
}

/// A complete media segment, beginning with an IDR picture that is
/// also its earliest picture in presentation order (SAP type 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    /// Presentation length, measured in ticks of [`Vod::timescale`].
    pub duration: u64,

    /// Size including the fragment headers, excluding `init.mp4`.
    pub bytes: u64,
}

/// One Period containing one video representation. [`Self::new`] checks
/// the numbers and derives the duration and buffering attributes. Direct
/// construction and edits are written as supplied, without revalidation.
//~ models dash-if-iop#3.2.2.2
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vod<'a> {
    /// Video configuration shared by the whole presentation.
    pub video: Avc,

    /// Ticks per second on the media sample timeline.
    pub timescale: u32,

    /// First sample's presentation tick on the unedited media timeline.
    /// It maps to the beginning of the Period, at zero seconds.
    pub presentation_time_offset: u64,

    /// One entry per numbered file, in playback order. Formatting uses only the durations.
    pub segments: &'a [Segment],

    /// Presentation length in seconds and nanoseconds.
    pub duration: Duration,

    /// Duration of the longest media segment, rounded up to nanoseconds.
    pub min_buffer_time: Duration,

    /// Bits per second sufficient to fetch each segment in its own duration.
    pub bandwidth: u32,
}

/// Why the supplied numbers cannot describe this presentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// A picture dimension or the number of ticks per picture is zero.
    Video,

    /// The clock is stopped or a sample time exceeds the exact integer range of JavaScript.
    Timeline,

    /// The presentation needs at least one segment.
    Empty,

    /// The zero-based segment is empty or ends between pictures.
    Segment(usize),

    /// The required bit rate exceeds the MPD's unsigned 32-bit field.
    Bandwidth,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Video => f.write_str("DASH needs positive picture dimensions and frame duration"),
            Self::Timeline => f.write_str("time outside the DASH presentation timeline"),
            Self::Empty => f.write_str("DASH needs at least one media segment"),
            Self::Segment(i) => write!(
                f,
                "DASH segment {i} (counting from zero) is empty or cuts a picture"
            ),
            Self::Bandwidth => f.write_str("DASH bandwidth exceeds 4294967295 bits per second"),
        }
    }
}

impl core::error::Error for Error {}

impl<'a> Vod<'a> {
    /// Describe `init.mp4` and consecutively numbered `.m4s` files.
    /// Supply the first segment's start in the same ticks as the durations.
    /// Use the first sample's decode time plus its composition offset.
    /// Omit the MP4 edit list so that receivers can seek correctly even
    /// when they ignore edits. The MPD maps that first timestamp to zero.
    ///
    /// The peak of the segment rates and a buffer of one longest segment
    /// let a receiver fetch any whole segment before it needs its first
    /// picture, starting at any segment. The initialization file is separate.
    ///
    /// # Errors
    /// Returns [`Error`] for invalid dimensions or frame duration, an empty
    /// presentation, zero bytes, partial pictures, unrepresentable times
    /// or an excessive bit rate. Endpoints including the offset must be
    /// below 2⁵³ for browser players. The media bytes are not inspected.
    //~ models dash-if-iop#3.2.8
    //~ models dash-if-iop#3.2.11
    pub fn new(
        video: Avc,
        timescale: u32,
        presentation_time_offset: u64,
        segments: &'a [Segment],
    ) -> Result<Self, Error> {
        if video.width == 0 || video.height == 0 || video.frame_ticks == 0 {
            return Err(Error::Video);
        }
        if segments.is_empty() {
            return Err(Error::Empty);
        }
        if timescale == 0 {
            return Err(Error::Timeline);
        }
        let mut end = presentation_time_offset;
        let mut longest = 0;
        let mut peak = 0;
        for (i, part) in segments.iter().enumerate() {
            if part.bytes == 0
                || part.duration == 0
                || part.duration % u64::from(video.frame_ticks) != 0
            {
                return Err(Error::Segment(i));
            }
            // DASH-IF restricted timing model §19. This also bounds each
            // individual duration and the first presentation timestamp.
            end = end
                .checked_add(part.duration)
                .filter(|&tick| tick < 1 << 53)
                .ok_or(Error::Timeline)?;
            longest = longest.max(part.duration);
            let bits = u128::from(part.bytes) * 8 * u128::from(timescale);
            peak = peak.max(bits.div_ceil(u128::from(part.duration)));
        }
        let bandwidth = u32::try_from(peak).map_err(|_| Error::Bandwidth)?;
        let scale = u64::from(timescale);
        let seconds = |ticks: u64, up: bool| {
            let whole = Duration::from_secs(ticks / scale);
            let nanos = (ticks % scale) * 1_000_000_000;
            whole
                + Duration::from_nanos(if up {
                    nanos.div_ceil(scale)
                } else {
                    nanos / scale
                })
        };

        // Do not extend the Period beyond its last sample. Only the
        // human-readable bounds are rounded. S@d stays in exact ticks.
        let duration = seconds(end - presentation_time_offset, false);
        Ok(Self {
            video,
            timescale,
            presentation_time_offset,
            segments,
            duration,
            min_buffer_time: seconds(longest, true),
            bandwidth,
        })
    }

    /// Write one run for every group of equal-length files, regardless
    /// of byte size. Only the first entry needs an explicit start time.
    fn timeline(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for run in self.segments.chunk_by(|a, b| a.duration == b.duration) {
            f.write_str("            <S")?;
            if first {
                write!(f, " t=\"{}\"", self.presentation_time_offset)?;
                first = false;
            }
            write!(f, " d=\"{}\"", run[0].duration)?;
            if run.len() > 1 {
                write!(f, " r=\"{}\"", run.len() - 1)?;
            }
            writeln!(f, "/>")?;
        }
        Ok(())
    }
}

/// Whole seconds and an optional fraction in an XML duration.
struct Seconds(Duration);

impl fmt::Display for Seconds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PT{}", self.0.as_secs())?;
        if self.0.subsec_nanos() != 0 {
            write!(f, ".{:09}", self.0.subsec_nanos())?;
        }
        f.write_str("S")
    }
}

/// Reduce the two ratios carried in the MPD. The raw path can supply 0:0.
fn divisor(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

impl fmt::Display for Vod<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Avc {
            profile: [p, c, l],
            width,
            height,
            frame_ticks,
        } = self.video;
        let aspect = divisor(width, height);
        let rate = divisor(self.timescale, frame_ticks);

        // Some probes only recognize an unprefixed MPD. All element and
        // attribute names, URIs and filenames are literals. The only
        // substitutions are numbers formatted here.
        writeln!(f, r#"<?xml version="1.0" encoding="UTF-8"?>"#)?;
        writeln!(
            f,
            r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static"
     profiles="urn:mpeg:dash:profile:isoff-live:2011"
     mediaPresentationDuration="{}" minBufferTime="{}">"#,
            Seconds(self.duration),
            Seconds(self.min_buffer_time)
        )?;
        // The first and last Period coincide in this static presentation.
        // DASH-IF restricted timing model §8.1.
        writeln!(
            f,
            r#"  <Period start="PT0S" duration="{}">"#,
            Seconds(self.duration)
        )?;
        writeln!(
            f,
            r#"    <AdaptationSet contentType="video" mimeType="video/mp4" segmentAlignment="true"
                   startWithSAP="1" par="{}:{}" width="{width}" height="{height}"
                   frameRate="{}/{}" scanType="progressive">"#,
            width / aspect,
            height / aspect,
            self.timescale / rate,
            frame_ticks / rate
        )?;
        writeln!(
            f,
            r#"      <Representation id="v" bandwidth="{}" codecs="avc1.{p:02X}{c:02X}{l:02X}" sar="1:1">"#,
            self.bandwidth
        )?;
        writeln!(
            f,
            r#"        <SegmentTemplate timescale="{}" presentationTimeOffset="{}"
                         initialization="init.mp4" media="$Number$.m4s" startNumber="1">"#,
            self.timescale, self.presentation_time_offset
        )?;
        writeln!(f, "          <SegmentTimeline>")?;
        self.timeline(f)?;
        writeln!(f, "          </SegmentTimeline>")?;
        writeln!(f, "        </SegmentTemplate>")?;
        writeln!(f, "      </Representation>")?;
        writeln!(f, "    </AdaptationSet>")?;
        writeln!(f, "  </Period>")?;
        writeln!(f, "</MPD>")
    }
}
