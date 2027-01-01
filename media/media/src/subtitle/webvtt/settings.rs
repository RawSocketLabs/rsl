//! Cue and region settings in `WebVTT` §§4.3–4.4.

use std::collections::BTreeSet;

/// Region names declared in the global blocks, bounded by the header size.
#[derive(Default)]
pub(super) struct Regions(BTreeSet<Box<str>>);

impl Regions {
    /// Each region needs exactly one ID. Attribute order does not matter.
    pub(super) fn insert(&mut self, body: &str) -> bool {
        let mut id = None;
        let mut used = [false; 6];
        for setting in body.split([' ', '\t', '\n']).filter(|s| !s.is_empty()) {
            let Some((name, value)) = setting.split_once(':') else {
                return false;
            };
            let index = match name {
                "id" if identifier(value) => {
                    id = Some(value);
                    0
                }
                "width" if percent(value) => 1,
                "lines" if digits(value) => 2,
                "regionanchor" if point(value) => 3,
                "viewportanchor" if point(value) => 4,
                "scroll" if value == "up" => 5,
                _ => return false,
            };
            if std::mem::replace(&mut used[index], true) {
                return false;
            }
        }
        id.is_some_and(|s| self.0.insert(s.into()))
    }

    pub(super) fn accepts(&self, settings: &str) -> bool {
        let mut used = [false; 6];
        for setting in settings.split([' ', '\t']).filter(|s| !s.is_empty()) {
            let Some((name, value)) = setting.split_once(':') else {
                return false;
            };
            let index = match name {
                "vertical" if matches!(value, "rl" | "lr") => 0,
                "line" if line(value) => 1,
                "position" if position(value) => 2,
                "size" if percent(value) => 3,
                "align" if matches!(value, "start" | "center" | "end" | "left" | "right") => 4,
                "region" if self.0.contains(value) => 5,
                _ => return false,
            };
            if std::mem::replace(&mut used[index], true) {
                return false;
            }
        }
        true
    }
}

fn identifier(text: &str) -> bool {
    !text.is_empty() && !text.bytes().any(|c| c.is_ascii_whitespace())
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|c| c.is_ascii_digit())
}

/// Check decimal percentages without rounding a long fraction down to 100.
fn percent(value: &str) -> bool {
    let Some(number) = value.strip_suffix('%') else {
        return false;
    };
    let (whole, fraction) = number.split_once('.').unwrap_or((number, "0"));
    if !digits(whole) || !digits(fraction) {
        return false;
    }
    let significant = whole.trim_start_matches('0');
    significant.len() < 3 || significant == "100" && fraction.bytes().all(|c| c == b'0')
}

fn point(value: &str) -> bool {
    value
        .split_once(',')
        .is_some_and(|(a, b)| percent(a) && percent(b))
}

fn line(value: &str) -> bool {
    let (n, align) = value.split_once(',').unwrap_or((value, "start"));
    matches!(align, "start" | "center" | "end")
        && (digits(n.strip_prefix('-').unwrap_or(n)) || percent(n))
}

fn position(value: &str) -> bool {
    let (n, align) = value.split_once(',').unwrap_or((value, "center"));
    matches!(align, "line-left" | "center" | "line-right") && percent(n)
}
