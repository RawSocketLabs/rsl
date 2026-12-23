use crate::{ErrorKind, character};
use alloc::{borrow::Cow, string::String};

fn reference(s: &str) -> Option<(char, &str)> {
    let (value, len) = match s.as_bytes() {
        [b'a', b'm', b'p', b';', ..] => ('&', 4),
        [b'l', b't', b';', ..] => ('<', 3),
        [b'g', b't', b';', ..] => ('>', 3),
        [b'q', b'u', b'o', b't', b';', ..] => ('"', 5),
        [b'a', b'p', b'o', b's', b';', ..] => ('\'', 5),
        [b'#', ..] => {
            let (name, tail) = s[1..].split_once(';')?;
            let (digits, base) = name.strip_prefix('x').map_or((name, 10), |hex| (hex, 16));
            if digits.starts_with('+') {
                return None;
            }
            let value = char::from_u32(u32::from_str_radix(digits, base).ok()?)
                .filter(|&c| character(c))?;
            return Some((value, tail));
        }
        _ => return None,
    };
    Some((value, &s[len..]))
}

/// Normalize literal whitespace before expanding references (XML 1.0 §§2.11, 3.3.3).
pub(super) fn decode(raw: &str, attribute: bool) -> Result<Cow<'_, str>, ErrorKind> {
    let special = |b| matches!(b, b'&' | b'\r') || attribute && matches!(b, b'\t' | b'\n');
    let needs_decoding = if raw.len() < 32 {
        raw.bytes().any(special)
    } else {
        crate::any_byte(raw.as_bytes(), special)
    };
    if !needs_decoding {
        return Ok(Cow::Borrowed(raw));
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;

    // Long literal runs often repeat. Skip clean blocks after the first one.
    // Only split the string at ASCII delimiters, even if a block divides UTF-8.
    let mut start = 0;
    while let Some(offset) = rest.as_bytes()[start..].iter().position(|&b| special(b)) {
        let index = start + offset;
        if index != 0 {
            out.push_str(&rest[..index]);
        }
        let byte = rest.as_bytes()[index];
        rest = &rest[index + 1..];
        match byte {
            b'&' => loop {
                let (value, tail) = reference(rest).ok_or(ErrorKind::Reference)?;
                out.push(value);
                let Some(next) = tail.strip_prefix('&') else {
                    rest = tail;
                    break;
                };
                rest = next;
            },
            b'\r' => {
                rest = rest.strip_prefix('\n').unwrap_or(rest);
                out.push(if attribute { ' ' } else { '\n' });
            }
            _ => out.push(' '),
        }

        start = 0;
        if index >= 128 {
            while let Some(block) = rest.as_bytes()[start..].get(..128) {
                if crate::any_byte(block, special) {
                    break;
                }
                start += 128;
            }
        }
    }
    out.push_str(rest);
    Ok(Cow::Owned(out))
}
