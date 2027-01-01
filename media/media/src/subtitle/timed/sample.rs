//! 3GPP timed text, TS 26.245 §§5.1, 5.11 and 5.15–5.17.

use std::borrow::Cow;

use media_isobmff::{Code, Track};
use media_types::Packing;

use super::style::Style;
use super::{Fault, SubtitleFormat};

/// One length-prefixed string and at most one counted box of 12-byte styles.
pub(super) const MAX_BYTES: u64 = 2 + 65_535 + 8 + 2 + 12 * 65_535;

/// Keep the ordinary borrowed string distinct from the markup we generate.
pub(super) enum Text<'a> {
    /// The destination format still needs to escape the source text.
    Plain(Cow<'a, str>),

    /// An escaped body with balanced emphasis tags for `WebVTT`.
    WebVtt(String),
}

/// The general MP4 reader does not interpret children of text entries.
/// Recognize the fixed fields and font table before trusting the payload.
pub(super) fn description(track: &Track, format: SubtitleFormat) -> Result<Style, Fault> {
    let [entry] = track.entries.as_slice() else {
        return Err(Fault::Description);
    };

    // 3GPP uses text. MP4 muxers also write sbtl and subt.
    if !matches!(track.handler, Code::TEXT | Code::SBTL | Code::SUBT)
        || &entry.codec.0 != b"tx3g"
        || entry.external
        || entry.original.is_some()
        || entry.packing != Packing::Whole
        || track.timing.packing != Packing::Whole
    {
        return Err(Fault::Description);
    }
    let (head, rest) = entry
        .bytes
        .split_first_chunk::<38>()
        .ok_or(Fault::Description)?;
    let default = Style::read(&head[30..]).ok_or(Fault::Description)?;
    if default.face != 0 && format != SubtitleFormat::WebVtt {
        return Err(Fault::Modifiers);
    }
    if head[..6] != [0; 6]
        || head[6..8] == [0, 0]
        || head[8..12] != [0; 4]
        || !head[12..14].iter().all(|b| matches!(b, 0 | 1 | 255))
        || head[26..30] != [0; 4]
    {
        return Err(Fault::Description);
    }
    let (code, table, mut rest) = atom(rest).ok_or(Fault::Description)?;
    if code != b"ftab" || !fonts(table, default.font) {
        return Err(Fault::Description);
    }

    // FFmpeg can copy the old bit-rate box and append a fresh one
    // on each remux. Neither changes the text or how to read it.
    while !rest.is_empty() {
        let (kind, data, tail) = atom(rest).ok_or(Fault::Description)?;
        if kind != b"btrt" || data.len() != 12 {
            return Err(Fault::Description);
        }
        rest = tail;
    }
    Ok(default)
}

fn atom(data: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let (size, after) = data.split_first_chunk::<4>()?;
    let len = usize::try_from(u32::from_be_bytes(*size)).ok()?;
    let (code, after) = after.split_first_chunk::<4>()?;
    let (body, tail) = after.split_at_checked(len.checked_sub(8)?)?;
    Some((code, body, tail))
}

fn fonts(data: &[u8], default: u16) -> bool {
    let Some((count, mut rest)) = data.split_first_chunk::<2>() else {
        return false;
    };
    let mut found = false;
    for _ in 0..u16::from_be_bytes(*count) {
        let Some((&[high, low, len], after)) = rest.split_first_chunk() else {
            return false;
        };
        let Some((name, after)) = after.split_at_checked(usize::from(len)) else {
            return false;
        };
        if unicode(name).is_err() {
            return false;
        }
        found |= u16::from_be_bytes([high, low]) == default;
        rest = after;
    }
    found && rest.is_empty()
}

/// The size is a byte count even when the string is UTF-16. A zero
/// length explicitly clears the text, including at the end of a track.
pub(super) fn decode(
    data: &[u8],
    default: Style,
    format: SubtitleFormat,
) -> Result<Option<Text<'_>>, Fault> {
    let (length, data) = data.split_first_chunk::<2>().ok_or(Fault::Sample)?;
    let n = usize::from(u16::from_be_bytes(*length));
    let (data, extra) = data.split_at_checked(n).ok_or(Fault::Sample)?;
    let records = if extra.is_empty() {
        &[][..]
    } else {
        if n == 0 || format != SubtitleFormat::WebVtt {
            return Err(Fault::Modifiers);
        }
        let (kind, body, tail) = atom(extra).ok_or(Fault::Modifiers)?;
        if kind != b"styl" || !tail.is_empty() {
            return Err(Fault::Modifiers);
        }
        let (count, runs) = body.split_first_chunk::<2>().ok_or(Fault::Style)?;
        let (records, left) = runs.as_chunks::<12>();
        if !left.is_empty() || records.len() != usize::from(u16::from_be_bytes(*count)) {
            return Err(Fault::Style);
        }
        records
    };
    if n == 0 {
        return Ok(None);
    }
    let s = unicode(data)?;
    if default.face != 0 || !records.is_empty() {
        return default.render(&s, records).map(Text::WebVtt).map(Some);
    }
    let s = if s.contains(['\r', '\u{85}', '\u{2028}', '\u{2029}']) {
        Cow::Owned(
            s.replace("\r\n", "\n")
                .replace(['\r', '\u{85}', '\u{2028}', '\u{2029}'], "\n"),
        )
    } else {
        s
    };
    Ok(Some(Text::Plain(s)))
}

fn unicode(data: &[u8]) -> Result<Cow<'_, str>, Fault> {
    let little = data.starts_with(&[0xff, 0xfe]);
    let text = if little || data.starts_with(&[0xfe, 0xff]) {
        let (units, tail) = data[2..].as_chunks::<2>();
        if !tail.is_empty() {
            return Err(Fault::Sample);
        }
        let words = units.iter().map(|&pair| {
            if little {
                u16::from_le_bytes(pair)
            } else {
                u16::from_be_bytes(pair)
            }
        });
        Cow::Owned(
            char::decode_utf16(words)
                .collect::<Result<String, _>>()
                .map_err(|_| Fault::Sample)?,
        )
    } else {
        Cow::Borrowed(std::str::from_utf8(data).map_err(|_| Fault::Sample)?)
    };
    if text.contains('\0') {
        return Err(Fault::Sample);
    }
    Ok(text)
}
