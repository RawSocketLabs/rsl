//! Map Matroska blocks to complete, millisecond-aligned text cues.

use std::borrow::Cow;
use std::fmt::Write;
use std::ops::Range;
use std::time::Duration;

use media_matroska::{Block, Element, Id, Track};
use media_types::Packing;

use super::webvtt::WebVtt;
use super::{SubtitleFault as Fault, SubtitleFormat, Totals};
use crate::ErrorKind;

/// Maximum restored cue length, including any stripped header.
pub(super) const LIMIT: u64 = 1 << 20;

/// Interval on the source clock, in milliseconds.
#[derive(Clone, Copy, Debug)]
pub(super) struct Window {
    /// The new time origin.
    start: u64,

    /// First millisecond excluded.
    end: u64,
}

impl Window {
    pub(super) fn keep(self, source: &Range<u64>) -> Option<Range<u64>> {
        let start = source.start.max(self.start);
        let end = source.end.min(self.end);
        (start < end).then(|| start - self.start..end - self.start)
    }

    pub(super) fn new(range: Option<(Duration, Option<Duration>)>) -> Result<Self, ErrorKind> {
        let millis = |time: Duration| {
            let n = u64::try_from(time.as_millis()).map_err(|_| ErrorKind::TimeRange)?;
            if Duration::from_millis(n) != time {
                return Err(ErrorKind::SubtitleRange);
            }
            Ok(n)
        };
        let (start, end) = range.unwrap_or_default();
        let start = millis(start)?;
        let end = end.map(millis).transpose()?.unwrap_or(u64::MAX);
        if start >= end {
            return Err(ErrorKind::SubtitleRange);
        }
        Ok(Self { start, end })
    }
}

/// Milliseconds on the source and output clocks. The full span is needed
/// for inline timestamps even if this cue lies outside the requested range.
pub(super) struct Timing {
    /// Interval of the unclipped cue on the source clock.
    pub(super) source: Range<u64>,

    /// Portion kept, in output milliseconds.
    pub(super) output: Option<Range<u64>>,

    /// Source time corresponding to zero in the output.
    pub(super) origin: u64,
}

/// State for a single selected track. Order is by start, even for overlaps.
pub(super) struct Cues {
    /// Original nanoseconds to subtract from each presentation time.
    delay: u64,

    /// Either plain text or a common prefix removed from each block.
    packing: Packing,

    /// Destination syntax.
    format: SubtitleFormat,

    /// Globals and cue identifiers for a native `WebVTT` track.
    native: Option<WebVtt>,

    /// Range in the original file.
    window: Window,

    /// Previous source start, including cues outside the selection.
    previous: Option<u64>,

    /// Only cues that made it into the output.
    pub(super) totals: Totals,
}

impl Cues {
    pub(super) fn new(track: Track, format: SubtitleFormat, window: Window) -> Result<Self, Fault> {
        // Do not flatten virtual tracks or ignore the retired TrackOffset.
        if track.kind != media_matroska::Kind::Subtitle
            || track.private_packing != Packing::Whole
            || !track.additions.is_empty()
            || track
                .other
                .iter()
                .any(|e| e.id == Id::TRACK_OPERATION || e.id.get() == 0x537f)
            || !matches!(track.timing.packing, Packing::Whole | Packing::Stripped(_))
        {
            return Err(Fault::Track);
        }
        let private = track.private.as_deref().unwrap_or_default();
        let native = match track.codec.as_str() {
            "S_TEXT/UTF8" if private.is_empty() => None,
            "S_TEXT/WEBVTT" if format == SubtitleFormat::WebVtt => Some(WebVtt::new(private)?),
            "S_TEXT/WEBVTT" => return Err(Fault::WebVttOutput),
            _ => return Err(Fault::Track),
        };
        Ok(Self {
            native,
            delay: track.timing.delay,
            packing: track.timing.packing,
            format,
            window,
            previous: None,
            totals: Totals::default(),
        })
    }

    /// Inspect framing and bound the restored size before reading any text.
    pub(super) fn payload<'a>(
        &self,
        block: &'a Block,
    ) -> Result<(Range<u64>, Option<&'a Element>), Fault> {
        if block.invisible || block.discard.start != 0 || block.discard.end != 0 {
            return Err(Fault::Block);
        }
        let mut extra = None;
        for element in &block.other {
            match element.id {
                Id::BLOCK_ADDITIONS if self.native.is_some() => {
                    if extra.is_some() {
                        return Err(Fault::Addition);
                    }
                    if element.body.end - element.body.start > LIMIT {
                        return Err(Fault::Size);
                    }
                    extra = Some(element);
                }
                Id::CODEC_STATE | Id::BLOCK_ADDITIONS => return Err(Fault::Block),
                _ => (),
            }
        }
        let mut packets = block.packets();
        let packet = packets.next().ok_or(Fault::Block)?;
        let mut ranges = packet.payload.ranges();
        let bytes = ranges.next().ok_or(Fault::Block)?;
        if packets.next().is_some() || ranges.next().is_some() {
            return Err(Fault::Block);
        }
        let prefix = match &self.packing {
            Packing::Stripped(header) => header.len() as u64,
            _ => 0,
        };
        if prefix.saturating_add(bytes.end - bytes.start) > LIMIT {
            return Err(Fault::Size);
        }
        Ok((bytes, extra))
    }

    fn timing(&mut self, block: &Block) -> Result<Timing, Fault> {
        const MS: u64 = 1_000_000;
        let pts = block
            .pts
            .and_then(|pts| u64::try_from(pts).ok())
            .and_then(|pts| pts.checked_sub(self.delay))
            .ok_or(Fault::Time)?;
        let duration = block.duration.filter(|&d| d > 0).ok_or(Fault::Duration)?;
        let end = pts.checked_add(duration).ok_or(Fault::Time)?;
        if !pts.is_multiple_of(MS) || !end.is_multiple_of(MS) {
            return Err(Fault::Precision);
        }
        if self.previous.is_some_and(|last| pts < last) {
            return Err(Fault::Order);
        }
        self.previous = Some(pts);
        let source = pts / MS..end / MS;
        Ok(Timing {
            output: self.window.keep(&source),
            origin: self.window.start,
            source,
        })
    }

    /// Validate the whole cue even when it lies outside the window.
    pub(super) fn push(
        &mut self,
        block: &Block,
        stored: &[u8],
        extra: Option<&[u8]>,
        out: &mut String,
    ) -> Result<(), Fault> {
        out.clear();
        let timing = self.timing(block)?;
        let data = self.packing.unpack(stored).ok_or(Fault::Track)?;
        let text = normalized(&data)?;
        if let Some(native) = &mut self.native {
            let text = text.strip_suffix('\n').unwrap_or(&text);
            if text.split('\n').any(str::is_empty) {
                return Err(Fault::Text);
            }
            native.append(out, &timing, extra, text)?;
            self.totals.record(timing.output, out)
        } else {
            self.totals.plain(self.format, out, timing.output, &text)
        }
    }
}

impl Totals {
    pub(super) fn plain(
        &mut self,
        format: SubtitleFormat,
        out: &mut String,
        output: Option<Range<u64>>,
        text: &str,
    ) -> Result<(), Fault> {
        let text = text.strip_suffix('\n').unwrap_or(text);
        if text
            .split('\n')
            .any(|s| s.trim_matches([' ', '\t']).is_empty())
        {
            return Err(Fault::Text);
        }
        format.check_plain(text)?;
        self.cue(format, out, output, |out| format.text(out, text))
    }

    /// Write the common framing only after validation of the entire body.
    pub(super) fn cue(
        &mut self,
        format: SubtitleFormat,
        out: &mut String,
        output: Option<Range<u64>>,
        body: impl FnOnce(&mut String),
    ) -> Result<(), Fault> {
        let Some(span) = &output else {
            return Ok(());
        };
        match format {
            SubtitleFormat::SubRip => {
                writeln!(out, "{}", self.count + 1).expect("writing a string");
            }
            SubtitleFormat::WebVtt if self.count == 0 => out.push_str("WEBVTT\n\n"),
            SubtitleFormat::WebVtt => (),
        }
        format.times(out, span);
        out.push('\n');
        body(out);
        out.push_str("\n\n");
        self.record(output, out)
    }

    fn record(&mut self, output: Option<Range<u64>>, out: &str) -> Result<(), Fault> {
        let Some(span) = output else {
            return Ok(());
        };
        if self.count == 0 {
            self.first = span.start;
        }
        self.count += 1;
        self.end = self.end.max(span.end);
        self.size = self.size.checked_add(out.len() as u64).ok_or(Fault::Size)?;
        Ok(())
    }
}

/// Normalize the allowed line endings without allocating for ordinary LF.
pub(super) fn normalized(bytes: &[u8]) -> Result<Cow<'_, str>, Fault> {
    let s = std::str::from_utf8(bytes).map_err(|_| Fault::Text)?;
    if s.contains('\0') {
        return Err(Fault::Text);
    }
    Ok(if s.contains('\r') {
        Cow::Owned(s.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(s)
    })
}

/// Some readers start another cue even without a blank line or number.
/// Allow ordinary arrows, but reject clock pairs including loose spacing,
/// signed fields and either decimal separator.
fn looks_like_timing(line: &str) -> bool {
    fn clock(mut s: &str) -> bool {
        for part in 0..3 {
            s = s.trim_start();
            s = s.strip_prefix(['+', '-']).unwrap_or(s);
            let tail = s.trim_start_matches(|c: char| c.is_ascii_digit());
            if tail.len() == s.len() {
                return false;
            }
            if part == 2 {
                return true;
            }
            let Some(rest) = tail.trim_start().strip_prefix(':') else {
                return false;
            };
            s = rest;
        }
        false
    }

    line.split_once("-->")
        .is_some_and(|(left, right)| clock(left) && clock(right))
}

impl SubtitleFormat {
    fn check_plain(self, text: &str) -> Result<(), Fault> {
        if self == SubtitleFormat::SubRip {
            for line in text.lines() {
                // FFmpeg splits longer lines, even mid-character. A new
                // line at that boundary may itself look like cue timing.
                if line.len() > 4095 {
                    return Err(Fault::LongLine);
                }
                if looks_like_timing(line) {
                    return Err(Fault::TimingLine);
                }
            }
        }
        Ok(())
    }

    pub(super) fn times(self, out: &mut String, span: &Range<u64>) {
        self.timestamp(out, span.start);
        out.push_str(" --> ");
        self.timestamp(out, span.end);
    }

    pub(super) fn timestamp(self, out: &mut String, ms: u64) {
        let separator = match self {
            Self::SubRip => ',',
            Self::WebVtt => '.',
        };
        write!(
            out,
            "{:02}:{:02}:{:02}{separator}{:03}",
            ms / 3_600_000,
            ms / 60_000 % 60,
            ms / 1_000 % 60,
            ms % 1_000
        )
        .expect("writing a string");
    }

    fn text(self, out: &mut String, text: &str) {
        match self {
            Self::SubRip => out.push_str(text),
            Self::WebVtt => {
                // A literal arrow, tag or entity must not change cue syntax.
                for ch in text.chars() {
                    escape(out, ch);
                }
            }
        }
    }
}

/// Append one literal character to the body of a `WebVTT` cue.
pub(super) fn escape(out: &mut String, ch: char) {
    match ch {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        c => out.push(c),
    }
}
