//! Plain 3GPP timed text, TS 26.245 §§5.1, 5.11 and 5.15–5.17.

use std::borrow::Cow;

use media_isobmff::{Code, Track};
use media_types::Packing;

use super::Fault;

/// The general MP4 reader does not interpret children of text entries.
/// Recognize the fixed fields and font table before trusting the payload.
pub(super) fn description(track: &Track) -> Result<(), Fault> {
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
    let font = u16::from_be_bytes([head[30], head[31]]);
    if head[..6] != [0; 6]
        || head[6..8] == [0, 0]
        || head[8..12] != [0; 4]
        || !head[12..14].iter().all(|b| matches!(b, 0 | 1 | 255))
        || head[26..30] != [0; 4]
        || head[32] != 0
    {
        return Err(Fault::Description);
    }
    let (code, table, rest) = atom(rest).ok_or(Fault::Description)?;
    if code != b"ftab" || !fonts(table, font) {
        return Err(Fault::Description);
    }

    // FFmpeg also writes a bit-rate box. No other extension is silently
    // ignored, particularly one that could change how the data is stored.
    if !rest.is_empty() {
        let (kind, data, tail) = atom(rest).ok_or(Fault::Description)?;
        if kind != b"btrt" || data.len() != 12 || !tail.is_empty() {
            return Err(Fault::Description);
        }
    }
    Ok(())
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
pub(super) fn decode(data: &[u8]) -> Result<Option<Cow<'_, str>>, Fault> {
    let (length, data) = data.split_first_chunk::<2>().ok_or(Fault::Sample)?;
    let n = usize::from(u16::from_be_bytes(*length));
    if n > data.len() {
        return Err(Fault::Sample);
    }
    if n != data.len() {
        return Err(Fault::Modifiers);
    }
    if n == 0 {
        return Ok(None);
    }
    let s = unicode(data)?;
    let s = if s.contains(['\r', '\u{85}', '\u{2028}', '\u{2029}']) {
        Cow::Owned(
            s.replace("\r\n", "\n")
                .replace(['\r', '\u{85}', '\u{2028}', '\u{2029}'], "\n"),
        )
    } else {
        s
    };
    Ok(Some(s))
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
