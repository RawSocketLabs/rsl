//! Restore Matroska `WebVTT` according to draft-ietf-cellar-codec §5.4.
//! Structural checks protect cue boundaries. CSS and text markup pass through.

mod settings;

use std::borrow::Cow;
use std::collections::BTreeSet;

use self::settings::Regions;

use super::cues::{LIMIT, Timing, normalized};
use super::{SubtitleFault as Fault, SubtitleFormat};

/// Only the global prefix and names are shared between cues.
pub(super) struct WebVtt {
    /// Emit once, before the first cue retained by the range.
    header: String,

    /// Names available to cue settings.
    regions: Regions,

    /// Cue IDs are unique in the file (`WebVTT` §4.1).
    names: BTreeSet<Box<str>>,

    /// Bytes available for names. Also bound the number of set entries.
    remaining: usize,
}

impl WebVtt {
    pub(super) fn new(private: &[u8]) -> Result<Self, Fault> {
        if private.len() as u64 > LIMIT {
            return Err(Fault::Size);
        }
        let header = normalized(private).map_err(|_| Fault::Header)?;
        let header = header.trim_end_matches('\n');
        let mut blocks = header.split("\n\n");
        let signature = blocks.next().ok_or(Fault::Header)?;
        if !keyword(signature, "WEBVTT") || signature.contains('\n') {
            return Err(Fault::Header);
        }
        let mut regions = Regions::default();
        for block in blocks {
            let block = block.trim_start_matches('\n');
            if block.contains("-->") {
                return Err(Fault::Header);
            }
            if block.is_empty() || note(block) {
                continue;
            }
            let (kind, body) = block.split_once('\n').ok_or(Fault::Header)?;
            match kind.trim_end_matches([' ', '\t']) {
                "STYLE" if !body.is_empty() => (),
                "REGION" if regions.insert(body) => (),
                _ => return Err(Fault::Header),
            }
        }
        Ok(Self {
            header: header.to_owned(),
            regions,
            names: BTreeSet::new(),
            remaining: 8 << 20,
        })
    }

    fn remember(&mut self, name: &str) -> Result<(), Fault> {
        if name.is_empty() {
            return Ok(());
        }
        if self.names.len() == 65_536 || name.len() > self.remaining {
            return Err(Fault::Identifiers);
        }
        if !self.names.insert(name.into()) {
            return Err(Fault::DuplicateId);
        }
        self.remaining -= name.len();
        Ok(())
    }

    /// Reassemble supplemental data before the payload. Validate every cue,
    /// including ones wholly outside the selected window.
    pub(super) fn append(
        &mut self,
        out: &mut String,
        timing: &Timing,
        extra: Option<&[u8]>,
        text: &str,
    ) -> Result<(), Fault> {
        let fields = Fields::read(extra)?;
        if !self.regions.accepts(fields.settings) {
            return Err(Fault::Addition);
        }
        self.remember(fields.id)?;
        if let Some(span) = &timing.output {
            if !self.header.is_empty() {
                out.push_str(&self.header);
                out.push_str("\n\n");
                self.header.clear();
            }
            if !fields.comments.is_empty() {
                out.push_str(&fields.comments);
                out.push_str("\n\n");
            }
            if !fields.id.is_empty() {
                out.push_str(fields.id);
                out.push('\n');
            }
            SubtitleFormat::WebVtt.times(out, span);
            if !fields.settings.is_empty() {
                out.push(' ');
                out.push_str(fields.settings);
            }
            out.push('\n');
        }
        payload(out, timing, text)?;
        if timing.output.is_some() {
            out.push_str("\n\n");
        }
        Ok(())
    }
}

/// The first two line breaks are significant even for empty data.
#[derive(Default)]
struct Fields<'a> {
    /// Appears after the cue end.
    settings: &'a str,

    /// Appears on its own line before the start.
    id: &'a str,

    /// NOTE blocks belong to the following cue.
    comments: Cow<'a, str>,
}

impl<'a> Fields<'a> {
    fn read(data: Option<&'a [u8]>) -> Result<Self, Fault> {
        let Some(data) = data else {
            return Ok(Self::default());
        };
        // Only LF separates the two fields. Keep a CRLF pair together,
        // but a bare CR cannot move part of an ID into a NOTE block.
        let data = std::str::from_utf8(data).map_err(|_| Fault::Addition)?;
        let (settings, rest) = data.split_once('\n').ok_or(Fault::Addition)?;
        let (id, comments) = rest.split_once('\n').ok_or(Fault::Addition)?;
        let settings = settings.strip_suffix('\r').unwrap_or(settings);
        let id = id.strip_suffix('\r').unwrap_or(id);
        let comments = normalized(comments.trim_end_matches(['\r', '\n']).as_bytes())
            .map_err(|_| Fault::Addition)?;
        if data.contains("-->")
            || data.contains('\0')
            || settings.contains('\r')
            || id.contains('\r')
            || !comments.is_empty() && !comments.split("\n\n").all(note)
        {
            return Err(Fault::Addition);
        }

        // Some demuxers skip entire blocks whose ID begins with a keyword.
        let prefix = id.trim_start_matches('\u{feff}');
        if !id.is_empty()
            && (prefix.trim().is_empty()
                || ["NOTE", "STYLE", "REGION", "WEBVTT"]
                    .iter()
                    .any(|name| prefix.starts_with(name)))
        {
            return Err(Fault::CueId);
        }
        Ok(Self {
            settings,
            id,
            comments,
        })
    }
}

fn keyword(line: &str, token: &str) -> bool {
    line.strip_prefix(token)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
}

fn note(block: &str) -> bool {
    block
        .lines()
        .next()
        .is_some_and(|line| keyword(line, "NOTE"))
}

/// A cue timestamp in a block is relative to the *unclipped* block start.
/// Preserve tags and entities exactly, rewriting only timestamp tags.
fn payload(out: &mut String, timing: &Timing, mut text: &str) -> Result<(), Fault> {
    if text.contains("-->") {
        return Err(Fault::WebVttText);
    }
    let mut previous = timing.source.start;
    while let Some((before, rest)) = text.split_once('<') {
        let (tag, after) = rest.split_once('>').ok_or(Fault::WebVttText)?;
        // A voice annotation may itself contain '<'. It does not start
        // another tag until the current annotation has ended.
        let name = tag.split([' ', '\t', '\n']).next().unwrap_or_default();
        if name.is_empty() || name.contains('<') {
            return Err(Fault::WebVttText);
        }
        if timing.output.is_some() {
            out.push_str(before);
            out.push('<');
        }
        if tag.as_bytes()[0].is_ascii_digit() {
            let at = timestamp(tag)
                .and_then(|delta| timing.source.start.checked_add(delta))
                .filter(|&at| previous < at && at < timing.source.end)
                .ok_or(Fault::Timestamp)?;
            previous = at;
            if let Some(span) = &timing.output {
                let relative = at
                    .checked_sub(timing.origin)
                    .filter(|&t| span.start < t && t < span.end)
                    .ok_or(Fault::ClippedTimestamp)?;
                SubtitleFormat::WebVtt.timestamp(out, relative);
            }
        } else if timing.output.is_some() {
            out.push_str(tag);
        }
        if timing.output.is_some() {
            out.push('>');
        }
        text = after;
    }
    if timing.output.is_some() {
        out.push_str(text);
    }
    Ok(())
}

/// Two-digit minutes and seconds, exactly three milliseconds digits
/// and optional hours of at least two digits (`WebVTT` §4.1).
fn timestamp(tag: &str) -> Option<u64> {
    let number = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| s.parse::<u64>().ok())
            .flatten()
    };
    let (clock, fraction) = tag.split_once('.')?;
    let (prefix, seconds) = clock.rsplit_once(':')?;
    let (hours, minutes) = prefix.split_once(':').unwrap_or(("00", prefix));
    if hours.len() < 2 || minutes.len() != 2 || seconds.len() != 2 || fraction.len() != 3 {
        return None;
    }
    let minutes = number(minutes).filter(|&n| n < 60)?;
    let seconds = number(seconds).filter(|&n| n < 60)?;
    let rest = (minutes * 60 + seconds) * 1000 + number(fraction)?;
    number(hours)?.checked_mul(3_600_000)?.checked_add(rest)
}
