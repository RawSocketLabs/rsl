//! Helpers shared by generated collection mappings.
use crate::{
    DecodeError, EncodeError, ValueError, ValueWriter, XmlDecodeValue, XmlEncodeValue, space,
};
use alloc::{borrow::Cow, string::String, vec::Vec};
use base64::{Engine, engine::general_purpose::STANDARD};

/// Layout of sibling list elements.
#[derive(Clone, Copy)]
pub enum Groups {
    /// One lexical value.
    Single,

    /// Up to this many items per group.
    Size(usize),

    /// Exactly this many balanced groups.
    Count(usize),
}

/// Resolved limits for one field.
#[derive(Clone, Copy)]
pub struct Bounds {
    /// Inclusive minimum.
    pub min: usize,

    /// Inclusive maximum.
    pub max: usize,

    /// Grouping of lexical lists.
    pub groups: Groups,
}

impl Bounds {
    /// Check total item count, including defaults.
    #[must_use]
    pub fn accepts(self, len: usize) -> bool {
        (self.min..=self.max).contains(&len)
            && match self.groups {
                Groups::Single => true,
                Groups::Size(n) => n != 0,
                Groups::Count(n) => n != 0 && len >= n,
            }
    }
}

fn join<T: XmlEncodeValue>(
    text: &mut String,
    items: &[T],
    sep: Option<&str>,
    writer: &dyn crate::encode::Contents,
    plan: &mut Option<crate::qname::Plan>,
    boolean: Option<crate::Boolean>,
) -> Result<(), EncodeError> {
    text.clear();
    let delimiter = sep.unwrap_or(" ");
    if delimiter.is_empty() {
        return Err(EncodeError::InvalidValue);
    }
    let numeric = boolean.map_or(writer.options().numeric, |mode| {
        mode != crate::Boolean::Text
    });
    let as_specified = writer.options().validation == crate::encoder::Validation::AsSpecified;
    let mut tokens = crate::qname::Tokens::default();
    for (i, item) in items.iter().enumerate() {
        let start = text.len();
        let mut out = ValueWriter::new(text);
        out.numeric = numeric;
        out.as_specified = as_specified;
        out.tokens = Some(&mut tokens);
        item.encode_value(&mut out)?;
        if !tokens.is_empty() {
            tokens.expand(writer, plan, text)?;
        }
        let end = text.len();
        if start == end
            || (sep.is_none()
                && text.as_bytes()[start..]
                    .iter()
                    .any(|&b| space(char::from(b))))
        {
            return Err(EncodeError::InvalidValue);
        }

        // Include the boundary to detect overlapping multicharacter delimiters.
        let more = i + 1 < items.len();
        if more {
            text.push_str(delimiter);
        }
        if sep.is_some() && text[start..].find(delimiter) != more.then_some(end - start) {
            return Err(EncodeError::InvalidValue);
        }
    }
    Ok(())
}

/// One list group staged in the scope of the element receiving it.
pub struct ListGroup<'a, T> {
    /// Slice for this occurrence.
    items: &'a [T],

    /// Explicit delimiter or XML whitespace.
    sep: Option<&'a str>,

    /// Explicit spelling for boolean items.
    boolean: Option<crate::Boolean>,

    /// Reuse one buffer across sibling groups.
    text: core::cell::RefCell<&'a mut String>,
}
impl ListGroup<'_, bool> {
    /// Override the encoder spelling for this group only.
    #[must_use]
    pub fn booleans(mut self, mode: crate::Boolean) -> Self {
        self.boolean = Some(mode);
        self
    }
}
impl<T: XmlEncodeValue> ListGroup<'_, T> {
    /// Emit an attribute after planning the entire list.
    /// # Errors
    /// Rejects invalid items and unavailable bindings.
    pub fn attribute(
        &self,
        out: &mut crate::ElementWriter<'_>,
        name: crate::Name<'_>,
    ) -> Result<(), EncodeError> {
        let mut plan = None;
        let mut text = self.text.borrow_mut();
        join(
            &mut text,
            self.items,
            self.sep,
            out.writer,
            &mut plan,
            self.boolean,
        )?;
        out.writer.attr(name, &text)?;
        if let Some(plan) = plan {
            out.writer.declare(plan.pending)?;
        }
        Ok(())
    }
}
impl<T: XmlEncodeValue> crate::XmlEncode for ListGroup<'_, T> {
    fn xml_encode(&self, out: &mut crate::ElementWriter<'_>) -> Result<(), EncodeError> {
        let mut plan = None;
        let mut text = self.text.borrow_mut();
        join(
            &mut text,
            self.items,
            self.sep,
            out.writer,
            &mut plan,
            self.boolean,
        )?;
        if let Some(plan) = plan {
            if crate::invalid_character(&text).is_some() {
                return Err(EncodeError::InvalidValue);
            }
            out.writer.declare(plan.pending)?;
        }
        out.writer.text(&text)
    }
}

/// Emit groups separately without storing a collection of groups.
/// # Errors
/// Rejects ambiguous items, invalid groups and failed writes.
pub fn write_list<T: XmlEncodeValue>(
    items: &[T],
    sep: Option<&str>,
    groups: Groups,
    mut emit: impl FnMut(ListGroup<'_, T>) -> Result<(), EncodeError>,
) -> Result<(), EncodeError> {
    let mut text = String::new();
    let mut group = |items: &[T]| {
        emit(ListGroup {
            items,
            sep,
            boolean: None,
            text: core::cell::RefCell::new(&mut text),
        })
    };
    match groups {
        Groups::Single => group(items)?,
        Groups::Size(n) => {
            if n == 0 {
                return Err(EncodeError::InvalidValue);
            }
            for chunk in items.chunks(n) {
                group(chunk)?;
            }
        }
        Groups::Count(n) => {
            if n == 0 || items.len() < n {
                return Err(EncodeError::InvalidValue);
            }
            let mut rest = items;
            for i in 0..n {
                let size = items.len() / n + usize::from(i < items.len() % n);
                let (chunk, tail) = rest.split_at(size);
                group(chunk)?;
                rest = tail;
            }
        }
    }
    Ok(())
}

/// Binary spelling.
#[derive(Clone, Copy)]
pub enum Binary {
    /// Standard alphabet with padding.
    Base64,

    /// Two uppercase digits per byte.
    Hex,
}
impl Binary {
    /// Encode bytes into one logical value.
    #[must_use]
    pub fn encode(self, bytes: &[u8]) -> String {
        match self {
            Self::Base64 => STANDARD.encode(bytes),
            Self::Hex => {
                const DIGITS: &[u8] = b"0123456789ABCDEF";
                let mut result = String::with_capacity(bytes.len() * 2);
                for b in bytes {
                    result.push(DIGITS[(b >> 4) as usize] as char);
                    result.push(DIGITS[(b & 15) as usize] as char);
                }
                result
            }
        }
    }

    /// Check decoded length before allocating the output.
    /// # Errors
    /// Rejects malformed binary text or too many decoded bytes.
    pub fn decode(self, text: &str, max: usize) -> Result<Vec<u8>, DecodeError> {
        let text = text.trim_matches(space);
        match self {
            Self::Base64 => {
                // A single byte threshold vectorizes the common unwrapped case.
                // Only XML whitespace may actually be removed.
                let n = if crate::any_byte(text.as_bytes(), |b| b <= b' ') {
                    text.bytes().filter(|b| !space(char::from(*b))).count()
                } else {
                    text.len()
                };
                if n % 4 != 0 || n / 4 > max.div_ceil(3) {
                    return Err(ValueError::Invalid.into());
                }
                let compact = if n == text.len() {
                    Cow::Borrowed(text)
                } else {
                    Cow::Owned(text.chars().filter(|c| !space(*c)).collect::<String>())
                };
                let padding = compact.len() - compact.trim_end_matches('=').len();
                if padding > 2 || n / 4 * 3 - padding > max {
                    return Err(ValueError::Invalid.into());
                }
                Ok(STANDARD
                    .decode(compact.as_bytes())
                    .map_err(|_| ValueError::Invalid)?)
            }
            Self::Hex => {
                if !text.len().is_multiple_of(2)
                    || text.len() / 2 > max
                    || crate::any_byte(text.as_bytes(), |b| !b.is_ascii_hexdigit())
                {
                    return Err(ValueError::Invalid.into());
                }
                let digit = |b: u8| {
                    if b.is_ascii_digit() {
                        b - b'0'
                    } else {
                        b.to_ascii_lowercase() - b'a' + 10
                    }
                };
                Ok(text
                    .as_bytes()
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| (digit(pair[0]) << 4) | digit(pair[1]))
                    .collect())
            }
        }
    }
}

/// Validate groups incrementally, keeping only the first and previous lengths.
pub struct List<T> {
    /// Flattened items.
    items: Vec<T>,

    /// Total and grouping limits.
    bounds: Bounds,

    /// Completed groups.
    seen: usize,

    /// Largest permitted balanced group.
    first: usize,

    /// Previous group size.
    last: usize,
}

impl<T> List<T> {
    /// Begin a list field.
    #[must_use]
    pub fn new(bounds: Bounds) -> Self {
        Self {
            items: Vec::new(),
            bounds,
            seen: 0,
            first: 0,
            last: 0,
        }
    }

    /// Parse one group and report whether a directional label needs regeneration.
    /// # Errors
    /// Rejects malformed tokens, excess items or invalid group sizes.
    pub fn read<'de>(
        &mut self,
        text: Cow<'de, str>,
        sep: Option<&str>,
        scope: crate::ValueScope<'_>,
    ) -> Result<bool, DecodeError>
    where
        T: XmlDecodeValue<'de>,
    {
        let mut remapped = false;
        self.read_with(text, sep, |token| {
            let value = T::decode_value_in(token, scope)?;
            remapped |= value.replay_label().is_ok_and(|label| label.is_some());
            Ok(value)
        })?;
        Ok(remapped)
    }

    fn read_with<'de>(
        &mut self,
        text: Cow<'de, str>,
        sep: Option<&str>,
        mut decode: impl FnMut(Cow<'de, str>) -> Result<T, ValueError>,
    ) -> Result<(), DecodeError> {
        let before = self.items.len();
        let limit = match self.bounds.groups {
            Groups::Single if self.seen == 0 => self.bounds.max,
            Groups::Size(n) if self.seen == 0 || self.last == n => n,
            Groups::Count(n) if self.seen < n => {
                if self.seen == 0 {
                    self.bounds.max
                } else {
                    self.last
                }
            }
            _ => return Err(DecodeError::Unexpected),
        };
        let mut push = |token: Cow<'de, str>| {
            if token.is_empty()
                || self.items.len() >= self.bounds.max
                || self.items.len() - before >= limit
            {
                return Err(ValueError::Invalid);
            }
            self.items.push(decode(token)?);
            Ok(())
        };
        match text {
            Cow::Borrowed(raw) => split(raw, sep, |s| push(Cow::Borrowed(s)))?,
            Cow::Owned(raw) => split(&raw, sep, |s| push(Cow::Owned(s.into())))?,
        }
        self.last = self.items.len() - before;
        if self.seen == 0 {
            self.first = self.last;
        }
        if (!matches!(self.bounds.groups, Groups::Single) && self.last == 0)
            || (matches!(self.bounds.groups, Groups::Count(_)) && self.first - self.last > 1)
        {
            return Err(ValueError::Invalid.into());
        }
        self.seen += 1;
        Ok(())
    }

    /// Return None only for an absent field.
    /// # Errors
    /// Rejects an incomplete set of balanced groups.
    pub fn finish(&mut self) -> Result<Option<Vec<T>>, DecodeError> {
        if self.seen == 0 {
            return Ok(None);
        }
        if matches!(self.bounds.groups,Groups::Count(n) if self.seen!=n) {
            return Err(DecodeError::Unexpected);
        }
        Ok(Some(core::mem::take(&mut self.items)))
    }
}

fn split<'a>(
    text: &'a str,
    sep: Option<&str>,
    mut push: impl FnMut(&'a str) -> Result<(), ValueError>,
) -> Result<(), ValueError> {
    match sep {
        Some("") => Err(ValueError::Invalid),
        Some(s) if !text.is_empty() => text.split(s).try_for_each(push),
        Some(_) => Ok(()),
        None => {
            // The four XML whitespace bytes are always UTF-8 boundaries.
            let mut start = 0;
            for (i, byte) in text.bytes().enumerate() {
                if space(char::from(byte)) {
                    if start != i {
                        push(&text[start..i])?;
                    }
                    start = i + 1;
                }
            }
            if start < text.len() {
                push(&text[start..])?;
            }
            Ok(())
        }
    }
}

/// Named children inside a collection wrapper.
pub struct NamedItems<'a, T>(pub crate::Name<'a>, pub &'a [T]);
impl<T: crate::XmlEncode> crate::XmlEncode for NamedItems<'_, T> {
    fn xml_encode(&self, e: &mut crate::ElementWriter<'_>) -> Result<(), EncodeError> {
        for item in self.1 {
            e.element(self.0, item)?;
        }
        Ok(())
    }
}

impl List<bool> {
    /// Parse bool tokens directly from the group's normalized text.
    /// # Errors
    /// Rejects malformed boolean tokens and invalid group sizes.
    pub fn read_booleans(
        &mut self,
        text: &str,
        sep: Option<&str>,
        mode: crate::Boolean,
    ) -> Result<(), DecodeError> {
        self.read_with(Cow::Borrowed(text), sep, |token| mode.parse(&token))
    }
}

/// Boolean items with an explicit child name inside a wrapper.
pub struct NamedBooleans<'a>(pub crate::Name<'a>, pub &'a [bool], pub crate::Boolean);
impl crate::XmlEncode for NamedBooleans<'_> {
    fn xml_encode(&self, e: &mut crate::ElementWriter<'_>) -> Result<(), EncodeError> {
        for &item in self.1 {
            e.value(self.0, self.2.spelling(item))?;
        }
        Ok(())
    }
}
