pub(crate) mod records;
use crate::{
    Error, ErrorKind as K, Name, XML, XMLNS, invalid_character, ncname, qname::Shared, space,
    stream::delimiter, value::decode,
};
use alloc::{borrow::Cow, string::String, vec::Vec};

/// Literal declarations borrow the document. Only declarations that needed
/// normalization require shared storage when their tags outlive the reader.
#[derive(Debug, Clone)]
pub(crate) enum Uri<'a> {
    /// Input, a retained ancestor, or an implicit namespace.
    Literal(&'a str),

    /// Keep the decoded string's buffer and share it across all names in scope.
    Normalized(Shared<String>),
}

impl core::ops::Deref for Uri<'_> {
    type Target = str;

    fn deref(&self) -> &str {
        match self {
            Self::Literal(s) => s,
            Self::Normalized(s) => s,
        }
    }
}

impl AsRef<str> for Uri<'_> {
    fn as_ref(&self) -> &str {
        self
    }
}

impl PartialEq for Uri<'_> {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

/// Hard bounds on a single input document.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Total input bytes. Also caps the aggregate serialized namespace
    /// declarations copied into decoded [`crate::RawElement`] values.
    pub bytes: usize,

    /// Simultaneous open elements.
    pub depth: usize,

    /// Attributes per tag including namespace declarations.
    pub attributes: usize,

    /// Total start tags.
    pub elements: usize,

    /// Bytes per text or CDATA event before normalization.
    pub text: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            bytes: 8 << 20,
            depth: 64,
            attributes: 128,
            elements: 100_000,
            text: 1 << 20,
        }
    }
}

/// Resolved name with original lexical spelling.
#[derive(Debug, Clone)]
pub struct Tag<'a> {
    /// Input `QName`.
    pub qualified: &'a str,

    /// Shared namespace binding.
    uri: Uri<'a>,
}
impl Tag<'_> {
    /// Decoder-owned tags still have the validated spelling from the reader.
    #[inline]
    pub(crate) fn matches(&self, name: Name<'_>) -> bool {
        if name.namespace.is_empty() {
            self.uri.is_empty() && self.qualified == name.local
        } else {
            self.name() == name
        }
    }

    /// Expanded name.
    #[must_use]
    pub fn name(&self) -> Name<'_> {
        Name::new(
            &self.uri,
            self.qualified
                .split_once(':')
                .map_or(self.qualified, |x| x.1),
        )
    }
}

/// Ordinary attribute after namespace resolution.
#[derive(Debug)]
pub struct Attribute<'a> {
    /// Attribute identity.
    pub tag: Tag<'a>,

    /// Normalized value.
    pub value: Cow<'a, str>,

    /// Original assignment, excluding leading whitespace.
    pub raw: &'a str,
}

/// Start tag and its ordinary attributes in document order.
#[derive(Debug)]
pub struct Element<'a> {
    /// Element identity.
    pub tag: Tag<'a>,

    /// Namespace declarations are consumed by the reader.
    pub attributes: Vec<Attribute<'a>>,
}
impl Element<'_> {
    /// Expanded name.
    #[must_use]
    pub fn name(&self) -> Name<'_> {
        self.tag.name()
    }
    /// Look up an attribute by expanded name.
    pub fn attribute<'n>(&self, name: impl Into<Name<'n>>) -> Option<&str> {
        let name = name.into();
        self.attributes
            .iter()
            .find(|a| a.tag.name() == name)
            .map(|a| a.value.as_ref())
    }
}

/// One document event. Empty tags produce both Start and End.
#[derive(Debug)]
pub enum Event<'a> {
    /// Start of an element.
    Start(Element<'a>),

    /// Matched closing tag.
    End(Tag<'a>),

    /// Decoded character data.
    Text(Cow<'a, str>),

    /// CDATA with normalized line endings and literal ampersands.
    CData(Cow<'a, str>),

    /// Literal comment body.
    Comment(&'a str),

    /// XML declaration body after the target.
    Declaration(&'a str),

    /// Literal target and instruction data.
    ProcessingInstruction(&'a str),
}

/// Open tag and scope restoration point.
#[derive(Clone)]
struct Frame<'a> {
    /// Original start tag.
    tag: Tag<'a>,

    /// Binding count before the start tag.
    base: usize,
}

impl Frame<'_> {
    /// Consume the exact qualified spelling after `</`, including the final `>`.
    fn exact_end<'s>(&self, input: &'s str) -> Option<&'s str> {
        input.strip_prefix(self.tag.qualified)?.strip_prefix('>')
    }
}

/// Key and prefix lengths, normalized value and original assignment.
/// The lengths index the assignment until all namespace declarations are known.
type PendingAttribute<'a> = (usize, usize, Cow<'a, str>, &'a str);

/// Pull parser for a complete document. Drain to None to validate the suffix.
#[derive(Clone)]
pub struct Reader<'a> {
    /// Unconsumed document suffix.
    rest: &'a str,

    /// Input length for offsets.
    size: usize,

    /// Empty between tags. Only the allocation survives namespace resolution.
    pending: Vec<PendingAttribute<'a>>,

    /// Stack of active namespace declarations.
    bindings: Vec<(&'a str, Uri<'a>)>,

    /// Bindings of a typed owner survive its closing tag until the callback returns.
    held_depth: usize,

    /// Shared namespace URIs for owned scalars.
    qnames: crate::qname::Cache,

    /// Aggregate allowance for namespace data copied into detached elements.
    detached: usize,

    /// Open elements.
    stack: Vec<Frame<'a>>,

    /// Emit a synthetic end on the next call.
    empty: bool,

    /// Remaining start tags and other bounds.
    limits: Limits,

    /// Whether the root has started.
    root: bool,

    /// Sticky input or parsing failure.
    failure: Option<Error>,
}

/// Sample a bounded suffix. Verify the entire prefix on every hit.
fn prefix_slot(prefix: &str) -> usize {
    let slot = prefix
        .bytes()
        .rev()
        .take(12)
        .fold(0u8, |hash, byte| hash.wrapping_mul(13).wrapping_add(byte));
    usize::from(slot & 127)
}

/// Index only the newest 128 bindings, oldest first so shadowing wins.
/// Entries are distances from the end. Empty slots probe the newest binding.
fn prefix_index(bindings: &[(&str, Uri<'_>)]) -> [u8; 128] {
    let mut slots = [0; 128];
    for (offset, (prefix, _)) in bindings.iter().rev().take(128).enumerate().rev() {
        slots[prefix_slot(prefix)] = u8::try_from(offset).expect("bounded binding window");
    }
    slots
}

/// Normalized scalar value and its unmodified source spelling.
type ScalarText<'a> = (Cow<'a, str>, &'a str);

type Result<T> = core::result::Result<T, K>;

/// Store one-based indices for up to 128 attributes. A crowded probe sequence
/// disables indexing for this and every remaining attribute on the tag.
fn index_attribute(
    slots: &mut [u8; 256],
    attributes: &[Attribute<'_>],
    local: &str,
    uri: &str,
) -> Result<bool> {
    // Sample a bounded suffix so long shared URIs are never hashed in full.
    let mut slot = local
        .bytes()
        .chain(uri.bytes().rev().take(4))
        .fold(0u8, |h, b| h.wrapping_mul(31).wrapping_add(b));
    for step in 1..=12 {
        let entry = &mut slots[usize::from(slot)];
        if *entry == 0 {
            *entry = u8::try_from(attributes.len() + 1).map_err(|_| K::Limit)?;
            return Ok(true);
        }
        let prior = &attributes[usize::from(*entry) - 1];
        if prior.tag.name().local == local && prior.tag.uri.as_ref() == uri {
            return Err(K::Duplicate);
        }
        slot = slot.wrapping_add(step);
    }
    Ok(false)
}

pub(crate) fn parts(s: &str) -> Result<(&str, &str)> {
    match s.split_once(':') {
        Some((p, l)) if ncname(p) && ncname(l) => Ok((p, l)),
        None if ncname(s) => Ok(("", s)),
        _ => Err(K::Name),
    }
}

fn take<'a, const N: usize>(s: &mut &'a str, end: &[u8; N]) -> Result<&'a str> {
    let offset = delimiter(s.as_bytes(), end).ok_or(K::Incomplete)?;
    let (value, tail) = s.split_at(offset);
    *s = &tail[N..];
    Ok(value)
}

/// Consume the delimiter only when the entire start tag is complete.
/// The return value indicates whether to synthesize an end event.
fn start_end(s: &mut &str) -> Option<bool> {
    if let Some(rest) = s.strip_prefix('>') {
        *s = rest;
        Some(false)
    } else {
        *s = s.strip_prefix("/>")?;
        Some(true)
    }
}

fn token_end(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>' | b'=')
}

/// Scan an ASCII start-tag `QName` once, returning its spelling and prefix.
/// The general parser handles Unicode and preserves error cursor positions.
fn start_name<'a>(s: &mut &'a str) -> Result<(&'a str, &'a str)> {
    let mut prefix_len = 0;
    let mut first = true;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'_' => first = false,
            b'0'..=b'9' | b'-' | b'.' if !first => (),
            b':' if !first && prefix_len == 0 => {
                prefix_len = i;
                first = true;
            }
            _ if !first && token_end(b) => {
                let (name, tail) = s.split_at(i);
                *s = tail;
                return Ok((name, &name[..prefix_len]));
            }
            _ => break,
        }
    }
    let name = token(s);
    Ok((name, parts(name)?.0))
}

fn token<'a>(s: &mut &'a str) -> &'a str {
    let n = s.bytes().position(token_end).unwrap_or(s.len());
    let (t, rest) = s.split_at(n);
    *s = rest;
    t
}

pub(crate) fn assignment<'a>(s: &mut &'a str) -> Result<(&'a str, &'a str)> {
    let key = token(s);
    *s = s
        .trim_start_matches(space)
        .strip_prefix('=')
        .ok_or(K::Syntax)?
        .trim_start_matches(space);
    let quote = s.chars().next().ok_or(K::Incomplete)?;
    if !matches!(quote, '"' | '\'') {
        return Err(K::Syntax);
    }
    *s = &s[1..];
    let end = s.find(quote).ok_or(K::Incomplete)?;
    let raw = &s[..end];
    *s = &s[end + 1..];
    if raw.contains('<') {
        return Err(K::Syntax);
    }
    Ok((key, raw))
}

fn declaration(mut data: &str) -> Result<()> {
    let mut stage = 0;
    while !data.is_empty() {
        if !data.starts_with(space) {
            return Err(K::Syntax);
        }
        data = data.trim_start_matches(space);
        if data.is_empty() {
            break;
        }
        stage = match (stage, assignment(&mut data)?) {
            (0, ("version", "1.0")) => 1,
            (1, ("encoding", v)) if v.eq_ignore_ascii_case("UTF-8") => 2,
            (1 | 2, ("standalone", "yes" | "no")) => 3,
            _ => return Err(K::Unsupported),
        };
    }
    if stage == 0 {
        return Err(K::Syntax);
    }
    Ok(())
}

impl<'a> Reader<'a> {
    pub(super) fn remaining(&self) -> &'a str {
        self.rest
    }
    pub(super) fn inherited(
        &mut self,
        out: &mut Vec<u8>,
        attributes: usize,
    ) -> core::result::Result<(), Error> {
        let base = self
            .stack
            .last()
            .ok_or(Error {
                kind: K::State,
                offset: self.size - self.rest.len(),
            })?
            .base;
        let mut seen = alloc::collections::BTreeSet::new();
        for (i, (prefix, uri)) in self.bindings.iter().enumerate().rev() {
            if seen.insert(*prefix) && i < base {
                if seen.len() > self.limits.attributes - attributes {
                    return Err(Error {
                        kind: K::Limit,
                        offset: self.size - self.rest.len(),
                    });
                }
                // Account for the assignment punctuation, optional colon and escaped URI.
                let fixed = r#" xmlns="""#.len() + usize::from(!prefix.is_empty()) + prefix.len();
                self.detached = self
                    .detached
                    .checked_sub(fixed)
                    .and_then(|left| crate::writer::charge_attribute(uri, left))
                    .ok_or(Error {
                        kind: K::Limit,
                        offset: self.size - self.rest.len(),
                    })?;
                crate::replay::binding(out, prefix, uri);
            }
        }
        Ok(())
    }

    pub(crate) fn hold_scope(&mut self) -> Option<(usize, usize)> {
        let base = self.stack.last().unwrap().base;
        if base == self.bindings.len() {
            return None;
        }
        let previous = core::mem::replace(&mut self.held_depth, self.stack.len());
        Some((previous, base))
    }
    pub(crate) fn release_scope(&mut self, (previous, base): (usize, usize)) {
        self.held_depth = previous;
        self.truncate_bindings(base);
    }
    fn truncate_bindings(&mut self, base: usize) {
        if self.bindings.len() > base {
            self.bindings.truncate(base);
            self.qnames.get_mut().truncate(base);
        }
    }
    pub(crate) fn value_scope(&self) -> crate::ValueScope<'_> {
        crate::ValueScope {
            bindings: &self.bindings,
            cache: &self.qnames,
        }
    }
    pub(super) fn local(&self) -> &[(&'a str, Uri<'a>)] {
        &self.bindings[self.stack.last().unwrap().base..]
    }
    pub(super) fn at_start(&self) -> bool {
        self.failure.is_some() || self.rest.len() == self.size
    }
    /// Use default resource bounds.
    #[must_use]
    pub fn new(bytes: &'a [u8]) -> Self {
        Self::with_limits(bytes, Limits::default())
    }
    /// Validate input size and encoding before parsing. Errors surface on the first read.
    #[must_use]
    pub fn with_limits(bytes: &'a [u8], limits: Limits) -> Self {
        Self::with_checked_prefix(bytes, limits, 0)
    }

    /// Streaming has already checked XML characters through a UTF-8 boundary.
    /// Reborrow the complete buffer as UTF-8 after any stream reallocations.
    pub(crate) fn with_checked_prefix(bytes: &'a [u8], limits: Limits, checked: usize) -> Self {
        Self::from_input(bytes.len(), limits, checked, || {
            core::str::from_utf8(bytes).map_err(|e| Error {
                kind: K::Character,
                offset: e.valid_up_to(),
            })
        })
    }

    /// Read UTF-8 text with default limits, checking XML characters as usual.
    #[must_use]
    pub fn from_text(text: &'a str) -> Self {
        Self::from_text_with_limits(text, Limits::default())
    }

    /// Read UTF-8 text with explicit limits. Sizes and offsets count bytes.
    #[must_use]
    pub fn from_text_with_limits(text: &'a str, limits: Limits) -> Self {
        Self::from_input(text.len(), limits, 0, || Ok(text))
    }

    fn from_input(
        size: usize,
        limits: Limits,
        checked: usize,
        utf8: impl FnOnce() -> core::result::Result<&'a str, Error>,
    ) -> Self {
        let input = if size > limits.bytes {
            Err(Error {
                kind: K::Limit,
                offset: 0,
            })
        } else {
            utf8().and_then(|s| {
                if let Some(offset) = invalid_character(&s[checked..]) {
                    Err(Error {
                        kind: K::Character,
                        offset: checked + offset,
                    })
                } else {
                    Ok(s)
                }
            })
        };
        Self {
            rest: input.unwrap_or(""),
            size,
            pending: Vec::new(),
            bindings: Vec::new(),
            held_depth: 0,
            qnames: crate::qname::Cache::default(),
            detached: limits.bytes,
            stack: Vec::new(),
            empty: false,
            limits,
            root: false,
            failure: input.err(),
        }
    }
    /// Inspect the next event without consuming input or changing budgets.
    /// # Errors
    /// Reports the same error as advancing the reader.
    pub fn peek(&self) -> core::result::Result<Option<Event<'a>>, Error> {
        self.clone().next_event()
    }

    /// Advance one event.
    /// # Errors
    /// Malformed input and resource errors are terminal.
    #[inline]
    pub fn next_event(&mut self) -> core::result::Result<Option<Event<'a>>, Error> {
        if let Some(e) = self.failure {
            return Err(e);
        }
        let offset = self.size - self.rest.len();
        self.advance().map_err(|kind| self.fail(kind, offset))
    }

    fn fail(&mut self, kind: K, offset: usize) -> Error {
        let error = Error { kind, offset };
        self.failure = Some(error);
        error
    }

    /// Dispatch a child without constructing a general event. A miss leaves
    /// the cursor untouched, including a pending synthetic end tag.
    #[inline]
    pub(crate) fn direct_start(&mut self) -> core::result::Result<Option<Element<'a>>, Error> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        if self.empty {
            return Ok(None);
        }
        let mut rest = self.rest;
        if !rest.starts_with('<') {
            rest = rest.trim_start_matches(space);
            if self.rest.len() - rest.len() > self.limits.text {
                return Ok(None);
            }
        }
        if !matches!(rest.as_bytes(), [b'<', next, ..] if !matches!(next,b'/'|b'!'|b'?')) {
            return Ok(None);
        }
        self.rest = rest;
        let offset = self.size - self.rest.len();
        self.rest = &self.rest[1..];
        self.open()
            .map(Some)
            .map_err(|kind| self.fail(kind, offset))
    }

    /// Consume a single text segment and its exact closing tag together.
    /// Mixed content and other end-tag spellings use the normal event parser.
    pub(crate) fn simple_text(&mut self) -> core::result::Result<Option<ScalarText<'a>>, Error> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        if self.empty {
            return Ok(None);
        }
        let Some((raw, tail)) = self.rest.split_once('<') else {
            return Ok(None);
        };
        let Some(frame) = self.stack.last() else {
            return Ok(None);
        };
        let Some(rest) = tail.strip_prefix('/').and_then(|s| frame.exact_end(s)) else {
            return Ok(None);
        };
        let base = frame.base;
        let offset = self.size - self.rest.len();
        self.rest = &self.rest[raw.len()..];
        let text = self
            .text_value(raw)
            .map_err(|kind| self.fail(kind, offset))?;
        self.rest = rest;

        // The exact match already verified the top frame. No end event escapes.
        self.stack.pop();
        if self.held_depth != self.stack.len() + 1 {
            self.truncate_bindings(base);
        }
        Ok(Some((text, raw)))
    }

    fn text_value(&self, text: &'a str) -> Result<Cow<'a, str>> {
        if text.len() > self.limits.text {
            return Err(K::Limit);
        }
        if !self.stack.is_empty() {
            // A single pass rules out references, line endings and ']]>'.
            // Slice membership keeps all three comparisons vectorizable.
            let special = |b| b"&\r]".contains(&b);
            let plain = if text.len() < 32 {
                !text.bytes().any(special)
            } else {
                !crate::any_byte(text.as_bytes(), special)
            };
            if plain {
                return Ok(Cow::Borrowed(text));
            }
        }
        if text.contains("]]>") || (self.stack.is_empty() && !text.chars().all(space)) {
            return Err(K::Syntax);
        }
        decode(text, false)
    }

    // Keep the event path visible to pull consumers so the compiler can
    // construct tags and events directly in the caller's result slot.
    #[inline]
    fn advance(&mut self) -> Result<Option<Event<'a>>> {
        if self.empty {
            self.empty = false;
            return self.close(None).map(Event::End).map(Some);
        }
        if self.rest.is_empty() {
            return if self.root && self.stack.is_empty() {
                Ok(None)
            } else {
                Err(K::Incomplete)
            };
        }
        let first = self.rest.len() == self.size;
        if first {
            self.rest = self.rest.strip_prefix('\u{feff}').unwrap_or(self.rest);
            if self.rest.is_empty() {
                return Err(K::Incomplete);
            }
        }
        self.advance_token(first)
    }

    // The incremental reader tracks the document start across receive windows.
    #[inline]
    fn advance_token(&mut self, first: bool) -> Result<Option<Event<'a>>> {
        let s = &mut self.rest;
        let event = if let Some(t) = s.strip_prefix("<!--") {
            *s = t;
            let comment = take(s, b"-->")?;
            if delimiter(comment.as_bytes(), b"--").is_some() || comment.ends_with('-') {
                return Err(K::Syntax);
            }
            Event::Comment(comment)
        } else if let Some(t) = s.strip_prefix("<![CDATA[") {
            if self.stack.is_empty() {
                return Err(K::Syntax);
            }
            *s = t;
            let body = take(s, b"]]>")?;
            if body.len() > self.limits.text {
                return Err(K::Limit);
            }
            Event::CData(if body.contains('\r') {
                Cow::Owned(body.replace("\r\n", "\n").replace('\r', "\n"))
            } else {
                Cow::Borrowed(body)
            })
        } else if let Some(t) = s.strip_prefix("<?") {
            *s = t;
            let body = take(s, b"?>")?;
            let target = body.split(space).next().unwrap_or("");
            if !ncname(target) {
                return Err(K::Name);
            }
            if target.eq_ignore_ascii_case("xml") {
                if !first || target != "xml" {
                    return Err(K::Syntax);
                }
                declaration(&body[3..])?;
                Event::Declaration(&body[3..])
            } else {
                Event::ProcessingInstruction(body)
            }
        } else if let Some(t) = s.strip_prefix("</") {
            if let Some(rest) = self.stack.last().and_then(|frame| frame.exact_end(t)) {
                *s = rest;
                return self.close(None).map(Event::End).map(Some);
            }

            // Preserve whitespace handling and syntax errors before comparing names.
            *s = t;
            let name = token(s);
            *s = s
                .trim_start_matches(space)
                .strip_prefix('>')
                .ok_or(K::Syntax)?;
            Event::End(self.close(Some(name))?)
        } else if s.starts_with("<!") {
            return Err(K::Unsupported);
        } else if let Some(t) = s.strip_prefix('<') {
            *s = t;
            Event::Start(self.open()?)
        } else {
            let (text, tail) = s.split_at(s.find('<').unwrap_or(s.len()));
            *s = tail;
            Event::Text(self.text_value(text)?)
        };
        Ok(Some(event))
    }

    #[inline]
    fn close(&mut self, end: Option<&str>) -> Result<Tag<'a>> {
        let frame = self.stack.pop().ok_or(K::Mismatch)?;
        if end.is_some_and(|q| q != frame.tag.qualified) {
            return Err(K::Mismatch);
        }
        if self.held_depth != self.stack.len() + 1 {
            self.truncate_bindings(frame.base);
        }
        Ok(frame.tag)
    }

    fn resolve(&self, qualified: &'a str, prefix: &str, attr: bool) -> Result<Tag<'a>> {
        // Keep empty URI comparisons on the same memory page as the name.
        let empty = Uri::Literal(&qualified[..0]);
        let uri = if prefix == "xml" {
            Uri::Literal(XML)
        } else if attr && prefix.is_empty() {
            empty
        } else if let Some((_, uri)) = self.bindings.iter().rev().find(|(p, _)| *p == prefix) {
            uri.clone()
        } else if prefix.is_empty() {
            empty
        } else {
            return Err(K::Namespace);
        };
        Ok(Tag { qualified, uri })
    }

    /// Resolve in source order so namespace and duplicate errors retain precedence.
    #[inline]
    fn resolve_attributes<const INDEXED: bool>(
        &mut self,
        pending: &mut Vec<PendingAttribute<'a>>,
    ) -> Result<Vec<Attribute<'a>>> {
        let mut attributes: Vec<Attribute> = Vec::with_capacity(pending.len());
        let mut slots = [0; 256];
        let mut indexed = INDEXED;
        let mut previous_prefix = "";
        let mut prefixes = None;
        let mut use_index = INDEXED && self.bindings.len() >= 16;
        for (key_len, prefix_len, value, raw) in pending.drain(..) {
            let key = &raw[..key_len];
            let prefix = &key[..prefix_len];
            let local = &key[prefix_len + usize::from(prefix_len != 0)..];

            // All declarations for this tag are now fixed.
            let tag = if let Some(previous) = attributes
                .last()
                .filter(|_| !prefix.is_empty() && prefix == previous_prefix)
            {
                Tag {
                    qualified: key,
                    uri: previous.tag.uri.clone(),
                }
            } else if use_index
                && !prefix.is_empty()
                && !previous_prefix.is_empty()
                && prefix != "xml"
            {
                // Skip the index if it cannot distinguish even the first pair.
                let slot = prefix_slot(prefix);
                if prefixes.is_none() && slot == prefix_slot(previous_prefix) {
                    use_index = false;
                    self.resolve(key, prefix, true)?
                } else {
                    let lookup = prefixes.get_or_insert_with(|| prefix_index(&self.bindings));
                    let offset = usize::from(lookup[slot]);
                    let (candidate, uri) = &self.bindings[self.bindings.len() - 1 - offset];
                    if *candidate == prefix {
                        Tag {
                            qualified: key,
                            uri: uri.clone(),
                        }
                    } else {
                        self.resolve(key, prefix, true)?
                    }
                }
            } else {
                self.resolve(key, prefix, true)?
            };
            previous_prefix = prefix;

            if indexed {
                indexed = index_attribute(&mut slots, &attributes, local, &tag.uri)?;
            }

            // An unprefixed attribute can never alias a prefixed one.
            if !indexed
                && attributes.iter().any(|a| {
                    if prefix.is_empty() {
                        a.tag.qualified == key
                    } else {
                        a.tag.name().local == local && a.tag.uri == tag.uri
                    }
                })
            {
                return Err(K::Duplicate);
            }
            attributes.push(Attribute { tag, value, raw });
        }
        Ok(attributes)
    }

    fn open(&mut self) -> Result<Element<'a>> {
        if self.stack.is_empty() && self.root {
            return Err(K::Syntax);
        }
        if self.stack.len() >= self.limits.depth || self.limits.elements == 0 {
            return Err(K::Limit);
        }
        self.limits.elements -= 1;
        self.root = true;
        let base = self.bindings.len();
        let s = &mut self.rest;
        let (q, prefix) = start_name(s)?;
        if let Some(empty) = start_end(s) {
            self.empty = empty;
            let tag = self.resolve(q, prefix, false)?;
            return Ok(self.push_element(tag, base, Vec::new()));
        }

        // Take ownership so a terminal error also drops any decoded values.
        let mut raw = core::mem::take(&mut self.pending);
        loop {
            let separated = s.starts_with(space);
            *s = s.trim_start_matches(space);
            if let Some(empty) = start_end(s) {
                self.empty = empty;
                break;
            }
            if s.is_empty() {
                return Err(K::Incomplete);
            }
            if !separated {
                return Err(K::Syntax);
            }
            if raw.len() + self.bindings.len() - base >= self.limits.attributes {
                return Err(K::Limit);
            }
            let before = *s;
            let (key, value) = assignment(s)?;
            let assignment = &before[..before.len() - s.len()];
            let (p, l) = parts(key)?;
            let value = decode(value, true)?;
            if key == "xmlns" || p == "xmlns" {
                let prefix = if p.is_empty() { "" } else { l };
                if prefix == "xmlns"
                    || value == XMLNS
                    || (prefix == "xml") != (value == XML)
                    || (!prefix.is_empty() && value.is_empty())
                {
                    return Err(K::Namespace);
                }
                if self.bindings[base..].iter().any(|(k, _)| *k == prefix) {
                    return Err(K::Duplicate);
                }
                let uri = match value {
                    Cow::Borrowed(s) => Uri::Literal(s),
                    Cow::Owned(s) => Uri::Normalized(Shared::new(s)),
                };
                self.bindings.push((prefix, uri));
            } else {
                // No later declaration can affect a final attribute. Resolve
                // the element first to preserve namespace error precedence.
                if raw.is_empty()
                    && let Some(empty) = start_end(s)
                {
                    self.empty = empty;
                    let tag = self.resolve(q, prefix, false)?;
                    let attribute = Attribute {
                        tag: self.resolve(key, p, true)?,
                        value,
                        raw: assignment,
                    };
                    self.pending = raw;
                    return Ok(self.push_element(tag, base, alloc::vec![attribute]));
                }

                // Both names borrow the assignment. Store offsets until all
                // declarations are known instead of retaining three slices.
                raw.push((key.len(), p.len(), value, assignment));
            }
        }

        // Declarations apply to the entire tag, including earlier attributes.
        let tag = self.resolve(q, prefix, false)?;
        let attributes = if raw.is_empty() {
            Vec::new()
        } else if raw.len() == 1 {
            // A lone attribute needs resolution but no duplicate search.
            let (len, prefix, value, assignment) = raw.pop().expect("one pending attribute");
            let tag = self.resolve(&assignment[..len], &assignment[..prefix], true)?;
            alloc::vec![Attribute {
                tag,
                value,
                raw: assignment
            }]
        } else if (12..=128).contains(&raw.len()) {
            self.resolve_attributes::<true>(&mut raw)?
        } else {
            self.resolve_attributes::<false>(&mut raw)?
        };
        self.pending = raw;
        Ok(self.push_element(tag, base, attributes))
    }

    fn push_element(
        &mut self,
        tag: Tag<'a>,
        base: usize,
        attributes: Vec<Attribute<'a>>,
    ) -> Element<'a> {
        self.stack.push(Frame {
            tag: tag.clone(),
            base,
        });
        Element { tag, attributes }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_fast_path_preserves_xml_rules_at_block_edges() {
        for len in [0, 28, 29, 30, 31, 32, 33, 254, 255, 256, 257, 511, 512] {
            let prefix = "a".repeat(len);
            for (raw, normalized, borrowed) in [
                ("測", "測", true),
                ("]]", "]]", true),
                ("]]&gt;", "]]>", false),
                ("\r\n測", "\n測", false),
                ("&#13;", "\r", false),
            ] {
                let wire = alloc::format!("<x>{prefix}{raw}</x>");
                let mut reader = Reader::from_text(&wire);
                reader.next_event().unwrap();
                let Some(Event::Text(text)) = reader.next_event().unwrap() else {
                    panic!("expected text");
                };
                assert_eq!(text, alloc::format!("{prefix}{normalized}"));
                assert_eq!(matches!(text, Cow::Borrowed(_)), borrowed);
            }
            for (raw, kind) in [("]]>", K::Syntax), ("&bad;", K::Reference)] {
                let wire = alloc::format!("<x>{prefix}{raw}</x>");
                let mut reader = Reader::from_text(&wire);
                reader.next_event().unwrap();
                assert_eq!(reader.next_event().unwrap_err(), Error { kind, offset: 3 });
            }
        }
    }

    #[test]
    fn direct_start_skips_only_within_limit_literal_indentation() {
        let limits = Limits {
            text: 3,
            ..Limits::default()
        };
        for (input, expected) in [
            ("<r>\r\n\t<x/>", Some("x")),
            ("<r>\r\n  <x/>", None),
            ("<r> x<x/>", None),
            ("<r> &#32;<x/>", None),
            ("<r> </r>", None),
            ("<r> <!--c--><x/>", None),
        ] {
            let mut reader = Reader::with_limits(input.as_bytes(), limits);
            reader.next_event().unwrap();
            let rest = reader.remaining();
            let start = reader.direct_start().unwrap();
            assert_eq!(start.as_ref().map(|e| e.tag.qualified), expected);
            if expected.is_none() {
                assert_eq!(reader.remaining(), rest);
            }
        }
        let mut reader = Reader::with_limits(b"<r>\r\n  <x/>", limits);
        reader.next_event().unwrap();
        assert!(reader.direct_start().unwrap().is_none());
        let error = reader.next_event().unwrap_err();
        assert_eq!((error.kind, error.offset), (K::Limit, 3));
    }

    #[test]
    fn exact_spaced_and_synthetic_ends_return_the_opening_tag() {
        for end in ["></p:測>", "></p:測 \t\r\n>", "/>"] {
            let input = alloc::format!("<r xmlns:p='outer'><p:測 xmlns:p='inner'{end}<p:x/></r>");
            let mut reader = Reader::new(input.as_bytes());
            reader.next_event().unwrap();
            reader.next_event().unwrap();
            for event in [reader.peek().unwrap(), reader.next_event().unwrap()] {
                let Some(Event::End(tag)) = event else {
                    panic!()
                };
                assert_eq!(tag.qualified, "p:測");
                assert_eq!(tag.name(), Name::new("inner", "測"));
            }
            let sibling = reader.direct_start().unwrap().unwrap();
            assert_eq!(sibling.name(), Name::new("outer", "x"));
            assert!(matches!(reader.next_event(), Ok(Some(Event::End(_)))));
            assert!(matches!(reader.next_event(), Ok(Some(Event::End(_)))));
            assert!(reader.next_event().unwrap().is_none());
        }
    }

    #[test]
    fn scalar_completion_unwinds_only_its_own_frame() {
        let mut reader = Reader::new(
            b"<r xmlns='outer'><x xmlns='inner' xmlns:p='local'>1&amp;2</x><x></x><y/></r>",
        );
        reader.next_event().unwrap();
        reader.direct_start().unwrap().unwrap();
        let (value, raw) = reader.simple_text().unwrap().unwrap();
        assert_eq!(value, "1&2");
        assert_eq!(raw, "1&amp;2");
        assert_eq!(reader.stack.len(), 1);
        assert_eq!(reader.bindings.len(), 1);
        let sibling = reader.direct_start().unwrap().unwrap();
        assert_eq!(sibling.name(), Name::new("outer", "x"));
        assert_eq!(reader.simple_text().unwrap().unwrap().1, "");
        reader.direct_start().unwrap().unwrap();
        assert!(reader.simple_text().unwrap().is_none());
        assert!(matches!(reader.next_event(), Ok(Some(Event::End(tag))) if tag.qualified == "y"));
        assert!(matches!(reader.next_event(), Ok(Some(Event::End(tag))) if tag.qualified == "r"));
        assert!(reader.next_event().unwrap().is_none());
    }

    #[test]
    fn nonexact_ends_preserve_error_precedence_and_offsets() {
        let start = "<p:x xmlns:p='u' xmlns:q='u'>";
        for (end, kind) in [
            ("</p:xx>", K::Mismatch),
            ("</p:X>", K::Mismatch),
            ("</q:x>", K::Mismatch),
            ("</p:x/>", K::Syntax),
            ("</p:x", K::Syntax),
            ("</p:x bad>", K::Syntax),
            ("</q:x bad>", K::Syntax),
        ] {
            let input = alloc::format!("{start}{end}");
            let mut reader = Reader::new(input.as_bytes());
            reader.next_event().unwrap();
            assert!(reader.simple_text().unwrap().is_none());
            assert_eq!(reader.remaining(), end);
            let error = reader.next_event().unwrap_err();
            assert_eq!(error.kind, kind);
            assert_eq!(error.offset, start.len());
            assert_eq!(reader.next_event().unwrap_err(), error);
        }
    }

    #[test]
    fn start_name_matches_general_parser_and_cursor() {
        let check = |input: &str| {
            let mut rest = input;
            let name = token(&mut rest);
            assert_eq!(ncname(name), crate::unicode_ncname(name), "{name:?}");
            let expected = parts(name).map(|(prefix, _)| (name, prefix));
            let mut actual = input;
            assert_eq!(start_name(&mut actual), expected, "{input:?}");
            assert_eq!(actual, rest, "{input:?}");
        };
        for byte in 0..=127u8 {
            let c = char::from(byte);
            for (left, right) in [("", "x>"), ("a", "b>"), ("a:", "b>"), ("a:b", "c>")] {
                check(&alloc::format!("{left}{c}{right}"));
            }
        }
        for name in [
            "",
            "a:",
            ":b",
            "a:b:c",
            "_a-0.b:_c.1",
            "製:造",
            "a:測",
            "e\u{301}",
            "a:·",
        ] {
            for suffix in ["", ">", "/>", " id='1'>", "\n>", "=>"] {
                check(&alloc::format!("{name}{suffix}"));
            }
        }
    }

    #[test]
    fn bare_starts_inherit_bindings_and_preserve_pending_storage() {
        let mut reader = Reader::new(
            "<r xmlns='outer' xmlns:p='inner' id='1'><p:_A-1.2></p:_A-1.2><測></測><b></b></r>"
                .as_bytes(),
        );
        reader.next_event().unwrap();
        let storage = reader.pending.as_ptr();
        for (namespace, local) in [("inner", "_A-1.2"), ("outer", "測"), ("outer", "b")] {
            let element = reader.direct_start().unwrap().unwrap();
            assert_eq!(element.name(), Name::new(namespace, local));
            assert!(element.attributes.is_empty());
            assert_eq!(reader.pending.as_ptr(), storage);
            assert!(matches!(reader.next_event(), Ok(Some(Event::End(_)))));
        }
        while reader.next_event().unwrap().is_some() {}
    }

    #[test]
    fn bare_start_errors_are_sticky_at_the_opening_delimiter() {
        for (input, kind) in [
            ("<r><p:x>", K::Namespace),
            ("<r><x:1>", K::Name),
            ("<r><x:y:z>", K::Name),
            ("<r><a=", K::Syntax),
            ("<r><a", K::Incomplete),
        ] {
            let mut reader = Reader::new(input.as_bytes());
            reader.next_event().unwrap();
            let error = reader.direct_start().unwrap_err();
            assert_eq!(error.kind, kind);
            assert_eq!(error.offset, 3);
            assert_eq!(reader.next_event().unwrap_err(), error);
        }
    }

    #[test]
    fn final_attribute_needs_no_pending_storage() {
        let source = br#"<p:r xmlns:p="urn:p" xmlns:q="urn:q" p:label="A &amp; B"/>"#;
        let mut reader = Reader::with_limits(
            source,
            Limits {
                attributes: 3,
                ..Limits::default()
            },
        );
        let Some(Event::Start(root)) = reader.next_event().unwrap() else {
            panic!()
        };
        assert_eq!(root.attribute(("urn:p", "label")), Some("A & B"));
        assert_eq!(reader.pending.capacity(), 0);
        assert_eq!(root.attributes[0].raw, r#"p:label="A &amp; B""#);
        let mut limited = Reader::with_limits(
            source,
            Limits {
                attributes: 2,
                ..Limits::default()
            },
        );
        assert_eq!(limited.next_event().unwrap_err().kind, K::Limit);
    }

    #[test]
    fn pending_storage_is_reused_without_sharing_returned_attributes() {
        let mut reader = Reader::new(
            br#"<r a="1" b="2" c="3" d="4" e="&amp;"><x/><y p:a="v" xmlns:p="urn:y"/></r>"#,
        );
        let Some(Event::Start(root)) = reader.next_event().unwrap() else {
            panic!()
        };
        let capacity = reader.pending.capacity();
        assert!(capacity >= 5);
        let storage = reader.pending.as_ptr();
        let Some(Event::Start(x)) = reader.next_event().unwrap() else {
            panic!()
        };
        assert!(x.attributes.is_empty());
        reader.next_event().unwrap();
        let Some(Event::Start(y)) = reader.next_event().unwrap() else {
            panic!()
        };
        assert_eq!(y.attributes.len(), 1);
        assert_eq!(y.attribute(("urn:y", "a")), Some("v"));
        assert_eq!(reader.pending.len(), 0);
        assert_eq!(reader.pending.capacity(), capacity);
        assert_eq!(reader.pending.as_ptr(), storage);
        drop(reader);
        assert_eq!(root.attribute("e"), Some("&"));
        assert_eq!(root.attributes[4].raw, r#"e="&amp;""#);
    }

    #[test]
    fn pending_values_are_dropped_on_parse_and_resolution_errors() {
        for (input, kind) in [
            (r#"<r a="&amp;" b="#, K::Incomplete),
            (r#"<r a="&amp;" p:b="2"/>"#, K::Namespace),
            (r#"<r a="&amp;" a="2"/>"#, K::Duplicate),
        ] {
            let mut reader = Reader::new(input.as_bytes());
            let error = reader.next_event().unwrap_err();
            assert_eq!(error.kind, kind);
            assert_eq!(reader.pending.capacity(), 0);
            assert_eq!(reader.next_event().unwrap_err(), error);
        }
    }

    #[test]
    fn attribute_lookup_follows_the_public_tag_after_relabeling() {
        let Some(Event::Start(mut element)) = Reader::new(b"<r id='7'/>").next_event().unwrap()
        else {
            panic!()
        };
        element.attributes[0].tag.qualified = "p:id";
        let name = element.attributes[0].tag.name();
        assert_eq!(element.attribute(name), Some("7"));
        assert_eq!(element.attribute("p:id"), None);
    }

    #[test]
    fn literal_and_normalized_namespaces_compare_by_value_after_the_reader_drops() {
        let wire = br#"<r xmlns:p="urn:a-b" xmlns:q="urn:a&#45;b"><p:x/><q:x/></r>"#;
        let mut reader = Reader::new(wire);
        let mut tags = Vec::new();
        while let Some(event) = reader.next_event().unwrap() {
            if let Event::Start(child) = event {
                tags.push(child.tag);
            }
        }
        drop(reader);
        assert!(matches!(tags[1].uri, Uri::Literal("urn:a-b")));
        assert!(matches!(tags[2].uri, Uri::Normalized(_)));
        assert_eq!(tags[1].name(), tags[2].name());
        assert_eq!(tags[1].uri, tags[2].uri);
        for count in [0, 16] {
            use core::fmt::Write;
            let mut extras = String::new();
            for i in 0..count {
                write!(extras, " a{i}='x'").unwrap();
            }
            let wire =
                alloc::format!("<r xmlns:p='a-b' xmlns:q='a&#45;b'{extras} p:x='1' q:x='2'/>");
            assert_eq!(
                Reader::new(wire.as_bytes()).next_event().unwrap_err().kind,
                K::Duplicate
            );
        }
    }

    #[test]
    fn empty_namespace_borrows_across_scopes() {
        let mut reader = Reader::new(br#"<r xmlns="outer"><a id="1"/><b xmlns=""><c/></b></r>"#);
        reader.next_event().unwrap();

        let Some(Event::Start(a)) = reader.next_event().unwrap() else {
            panic!()
        };
        assert!(matches!(a.attributes[0].tag.uri, Uri::Literal("")));
        while let Some(event) = reader.next_event().unwrap() {
            if let Event::Start(element) = event {
                assert!(matches!(element.tag.uri, Uri::Literal("")));
            }
        }
    }
}
