use crate::{ErrorKind, character};
use alloc::{borrow::Cow, string::String};

fn reference(s: &str) -> Option<char> {
    match s {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => {
            let (digits, base) = if let Some(hex) = s.strip_prefix("#x") {
                (hex, 16)
            } else {
                (s.strip_prefix('#')?, 10)
            };
            if digits.starts_with('+') {
                return None;
            }
            char::from_u32(u32::from_str_radix(digits, base).ok()?).filter(|&c| character(c))
        }
    }
}

/// Normalize literal whitespace before expanding references (XML 1.0 §§2.11, 3.3.3).
pub(super) fn decode(raw: &str, attribute: bool) -> Result<Cow<'_, str>, ErrorKind> {
    if !(raw.contains(['&', '\r']) || attribute && raw.contains(['\t', '\n'])) {
        return Ok(Cow::Borrowed(raw));
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '&' => {
                let (name, tail) = chars.as_str().split_once(';').ok_or(ErrorKind::Reference)?;
                out.push(reference(name).ok_or(ErrorKind::Reference)?);
                chars = tail.chars();
            }
            '\r' => {
                if chars.as_str().starts_with('\n') {
                    chars.next();
                }
                out.push(if attribute { ' ' } else { '\n' });
            }
            '\t' | '\n' if attribute => out.push(' '),
            _ => out.push(c),
        }
    }
    Ok(Cow::Owned(out))
}
