//! Map 3GPP TS 26.245 §§5.2, 5.15 and 5.17.1.1 to `WebVTT` cue spans.

use super::super::cues::{LIMIT, escape};
use super::Fault;
use std::ops::BitAnd;

/// Style fields common to the sample description and every override.
#[derive(Clone, Copy)]
pub(super) struct Style {
    /// Identifier in this description's font table.
    pub(super) font: u16,

    /// Low bits select bold, italic and underline, in that order.
    pub(super) face: u8,

    /// Nominal size and RGBA must remain the track defaults.
    appearance: [u8; 5],
}

impl Style {
    /// Read the eight style bytes after the character range.
    pub(super) fn read(data: &[u8]) -> Option<Self> {
        let (&[high, low, face], rest) = data.split_first_chunk()?;
        if face > 7 {
            return None;
        }
        Some(Self {
            font: u16::from_be_bytes([high, low]),
            face,
            appearance: rest.try_into().ok()?,
        })
    }

    /// Walk the string once, counting Unicode scalars before normalizing
    /// line endings. The UTF-16 byte order mark has already been consumed.
    pub(super) fn render(self, text: &str, records: &[[u8; 12]]) -> Result<String, Fault> {
        let mut chars = text.chars();
        let mut output = Markup::default();
        let mut position = 0;
        for record in records {
            let start = u16::from_be_bytes([record[0], record[1]]);
            let end = u16::from_be_bytes([record[2], record[3]]);
            let style = Self::read(&record[4..]).ok_or(Fault::Style)?;
            if start < position
                || end < start
                || style.font != self.font
                || style.appearance != self.appearance
            {
                return Err(Fault::Style);
            }
            for (to, face) in [(start, self.face), (end, style.face)] {
                for _ in position..to {
                    output.push(chars.next().ok_or(Fault::Style)?, face)?;
                }
                position = to;
            }
        }
        for ch in chars {
            output.push(ch, self.face)?;
        }
        output.finish()
    }
}

/// A line break never gets a span of its own. The next letter reopens
/// the requested tags, even across a break inside one style record.
#[derive(Default)]
struct Markup {
    /// Escaped text with only the tags generated here.
    body: String,

    /// Open tags in fixed nesting order.
    face: u8,

    /// The current line contains more than horizontal whitespace.
    visible: bool,

    /// Consume a following LF without displaying a second break.
    cr: bool,
}

impl Markup {
    /// Consume one source scalar, normalizing breaks and escaping cue text.
    fn push(&mut self, ch: char, face: u8) -> Result<(), Fault> {
        let after_cr = self.cr;
        self.cr = ch == '\r';
        match ch {
            '\n' if after_cr => (),
            '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}' => {
                if !self.visible {
                    return Err(Fault::Text);
                }
                self.change(0);
                self.body.push('\n');
                self.visible = false;
            }
            _ => {
                self.visible |= !matches!(ch, ' ' | '\t');
                self.change(face);
                escape(&mut self.body, ch);
            }
        }
        if self.body.len() as u64 > LIMIT {
            return Err(Fault::Size);
        }
        Ok(())
    }

    /// Keep tags balanced across changes in emphasis.
    fn change(&mut self, face: u8) {
        const TAGS: [(u8, &str, &str); 3] =
            [(1, "<b>", "</b>"), (2, "<i>", "</i>"), (4, "<u>", "</u>")];
        if self.face == face {
            return;
        }
        for (bit, _, close) in TAGS.into_iter().rev() {
            if self.face.bitand(bit) != 0 {
                self.body.push_str(close);
            }
        }
        for (bit, open, _) in TAGS {
            if face.bitand(bit) != 0 {
                self.body.push_str(open);
            }
        }
        self.face = face;
    }

    /// Close the last span and allow one trailing line break.
    fn finish(mut self) -> Result<String, Fault> {
        self.change(0);
        if !self.visible {
            if !self.body.ends_with('\n') {
                return Err(Fault::Text);
            }
            self.body.pop();
        }
        if self.body.len() as u64 > LIMIT {
            return Err(Fault::Size);
        }
        Ok(self.body)
    }
}
