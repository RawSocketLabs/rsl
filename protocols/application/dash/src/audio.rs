//! AAC-LC uses one tick per decoded sample, including encoder priming.

use core::fmt;
use core::time::Duration;

use crate::{Error, Extent, Segment, Vod, presentation, seconds, timeline};

/// An AAC-LC representation. Each file holds complete access units.
/// Its first sample timestamp can precede the first audible sample.
/// Format directly for audio alone or use [`Vod::with_audio`].
///
/// The caller verifies the unencrypted media, a single configuration
/// and no MP4 edits. Formatting writes public fields as supplied.
///
/// ```
/// use dash::{Aac, Segment};
///
/// let files = [
///     Segment { duration: 49_152, bytes: 2749 },
///     Segment { duration: 47_872, bytes: 2723 },
/// ];
/// let audio = Aac::new(48_000, 1, 0, 1024, 96_000, &files)?;
/// assert_eq!(audio.duration.as_secs(), 2);
/// let xml = audio.to_string();
/// assert!(xml.contains(r#"presentationTimeOffset="1024""#));
/// assert!(xml.contains(r#"<S t="0" d="49152"/>"#));
/// # Ok::<(), dash::Error>(())
/// ```
//~ models dash-if-iop#6.3.3.2
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Aac<'a> {
    /// Track ticks per second, equal to the sample rate.
    pub sample_rate: u32,

    /// One for mono, two for stereo.
    pub channels: u8,

    /// First coded sample's timestamp, used for the first `S@t`.
    pub first_timestamp: u64,

    /// First audible sample's timestamp. This maps to the Period start.
    pub presentation_time_offset: u64,

    /// Number of audible samples per channel, before combining with video.
    pub samples: u64,

    /// One entry per numbered audio file, in playback order.
    pub segments: &'a [Segment],

    /// Audible duration, rounded down to nanoseconds.
    pub duration: Duration,

    /// Longest media segment rounded up to nanoseconds.
    pub min_buffer_time: Duration,

    /// Peak segment rate raised to meet playback deadlines after priming,
    /// rounded up to bits per second.
    pub bandwidth: u32,
}

impl<'a> Aac<'a> {
    /// Build a standalone audio MPD. Supply the raw first timestamp and
    /// the timestamp at which audio becomes audible, both on the track
    /// clock. Counter values include any encoder delay. Only the final
    /// access unit can have a shortened duration in the MP4.
    ///
    /// # Errors
    /// Accepts mono or stereo at 44.1 or 48 kHz with 1024 samples per
    /// access unit. At most one access unit may precede the audible
    /// interval. The first file and last access unit must overlap it.
    /// Rejects empty files, unrepresentable rates and endpoints at or
    /// above 2⁵³ ticks.
    pub fn new(
        sample_rate: u32,
        channels: u8,
        first_timestamp: u64,
        presentation_time_offset: u64,
        samples: u64,
        segments: &'a [Segment],
    ) -> Result<Self, Error> {
        if !matches!(sample_rate, 44_100 | 48_000) || !matches!(channels, 1 | 2) || samples == 0 {
            return Err(Error::Audio);
        }
        let extent = Extent::measure(first_timestamp, sample_rate, segments, |ticks, last| {
            last || ticks % 1024 == 0
        })?;
        let priming = presentation_time_offset
            .checked_sub(first_timestamp)
            .ok_or(Error::Audio)?;
        let end = presentation_time_offset
            .checked_add(samples)
            .ok_or(Error::Audio)?;
        if priming > 1024 || priming >= segments[0].duration || end > extent.end {
            return Err(Error::Audio);
        }
        let final_start = Self::last_frame(first_timestamp, extent.end);
        let duration = seconds(samples, sample_rate, false);
        if !includes(
            duration,
            final_start.saturating_sub(presentation_time_offset),
            sample_rate,
        ) {
            return Err(Error::Audio);
        }

        // At a seek the longest-segment buffer covers any single file
        // at the peak segment rate. At startup the first file plays for
        // fewer ticks than it contains, advancing every later deadline.
        let mut bandwidth = extent.bandwidth;
        if priming != 0 && segments.len() > 1 {
            let mut deadline = extent.longest + segments[0].duration - priming;
            let mut bytes = u128::from(segments[0].bytes);
            for file in &segments[1..] {
                bytes += u128::from(file.bytes);

                // Extent bounds every segment rate by u32::MAX and
                // the sum of durations by 2^53, so this fits in 85 bits.
                let rate = (bytes * 8 * u128::from(sample_rate)).div_ceil(u128::from(deadline));
                bandwidth = bandwidth.max(u32::try_from(rate).map_err(|_| Error::Bandwidth)?);
                deadline += file.duration;
            }
        }
        Ok(Self {
            sample_rate,
            channels,
            first_timestamp,
            presentation_time_offset,
            samples,
            segments,
            duration,
            min_buffer_time: seconds(extent.longest, sample_rate, true),
            bandwidth,
        })
    }

    /// Start of the access unit containing the last coded sample tick.
    fn last_frame(first: u64, end: u64) -> u64 {
        first + ((end - first - 1) / 1024) * 1024
    }

    //~ models etsi-ts-103-285#B.1
    //~ models rfc6381#3.3
    pub(super) fn adaptation(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            r#"    <AdaptationSet contentType="audio" mimeType="audio/mp4" segmentAlignment="true"
                   startWithSAP="1" audioSamplingRate="{}">
      <AudioChannelConfiguration schemeIdUri="urn:mpeg:mpegB:cicp:ChannelConfiguration" value="{}"/>
      <Representation id="a" bandwidth="{}" codecs="mp4a.40.2">
        <SegmentTemplate timescale="{}" presentationTimeOffset="{}"
                         initialization="audio-init.mp4" media="audio-$Number$.m4s" startNumber="1">"#,
            self.sample_rate,
            self.channels,
            self.bandwidth,
            self.sample_rate,
            self.presentation_time_offset
        )?;
        timeline(f, self.first_timestamp, self.segments)
    }
}

impl fmt::Display for Aac<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        presentation(f, self.duration, self.min_buffer_time, None, Some(self))
    }
}

/// Two independently segmented representations in one static Period.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioVideo<'a> {
    /// AVC with numbered files starting at `1.m4s`.
    pub video: Vod<'a>,

    /// AAC-LC with numbered files starting at `audio-1.m4s`.
    pub audio: Aac<'a>,
}

impl<'a> Vod<'a> {
    /// Pair tracks whose playback starts coincide. Segment boundaries
    /// need not match. The shorter duration ends the Period, so neither
    /// representation can run out of media before the other.
    ///
    /// # Errors
    /// Revalidates both descriptions and recomputes their derived fields.
    /// Rejects a common duration that excludes a whole final picture or
    /// access unit on either track.
    pub fn with_audio(&self, audio: &Aac<'a>) -> Result<AudioVideo<'a>, Error> {
        let video = Self::new(
            self.video,
            self.timescale,
            self.presentation_time_offset,
            self.segments,
        )?;
        let audio = Aac::new(
            audio.sample_rate,
            audio.channels,
            audio.first_timestamp,
            audio.presentation_time_offset,
            audio.samples,
            audio.segments,
        )?;

        // Constructors bound each complete timeline below 2^53.
        let duration = video.duration.min(audio.duration);
        let pictures = video.segments.iter().map(|s| s.duration).sum::<u64>();
        let video_last = pictures - u64::from(video.video.frame_ticks);
        let end = audio.first_timestamp + audio.segments.iter().map(|s| s.duration).sum::<u64>();
        let audio_last = Aac::last_frame(audio.first_timestamp, end)
            .saturating_sub(audio.presentation_time_offset);
        if !includes(duration, video_last, video.timescale)
            || !includes(duration, audio_last, audio.sample_rate)
        {
            return Err(Error::Alignment);
        }
        Ok(AudioVideo { video, audio })
    }
}

/// Compare the Period actually signaled, including its nanosecond rounding,
/// with the exact start of the last sample on this track.
fn includes(period: Duration, start: u64, scale: u32) -> bool {
    period.as_nanos() * u128::from(scale) > u128::from(start) * 1_000_000_000
}

impl AudioVideo<'_> {
    /// Playback length common to the two tracks.
    #[must_use]
    pub fn duration(&self) -> Duration {
        self.video.duration.min(self.audio.duration)
    }

    /// Enough buffering time to fetch the longest segment on either track.
    #[must_use]
    pub fn min_buffer_time(&self) -> Duration {
        self.video.min_buffer_time.max(self.audio.min_buffer_time)
    }
}

impl fmt::Display for AudioVideo<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        presentation(
            f,
            self.duration(),
            self.min_buffer_time(),
            Some(&self.video),
            Some(&self.audio),
        )
    }
}
