pub(crate) mod records;
use crate::{Encoder, Error, ErrorKind as K, Name, XML, XMLNS, character, encoder::Prefix, ncname};
use alloc::{borrow::Cow, boxed::Box, format, string::String, vec::Vec};
use core::num::NonZeroUsize;

/// Whether opaque markup can shadow the document's namespace bindings.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// Generated with the original root bindings in scope.
    Generated,

    /// Restored markup already supplies all start-tag attributes.
    Restored,

    /// Generated beneath a restored tag, with locally established bindings.
    BelowRestored,
}

/// A depth that cannot occur in an in-memory element stack.
const CANCELLED: usize = usize::MAX;

/// One open output element.
struct Frame {
    /// Buffer position before the opening delimiter.
    offset: usize,

    /// One-based index of the most recent direct child break, or zero.
    last_child: usize,

    /// Character data forbids whitespace insertion.
    mixed: bool,

    /// Exclusive end of the qualified name in the output buffer.
    name_end: usize,

    /// Namespace declared by this element, empty when inherited or implicit.
    binding: Box<str>,

    /// One-based depth of the most recent element declaration in scope.
    scope: Option<NonZeroUsize>,

    /// Source of the start tag and its inherited bindings.
    origin: Origin,

    /// End of assignments, or zero while the start tag is pending.
    attrs_end: usize,
}

/// Duplicate checks need only the current open start tag. Local names are
/// unescaped and stay at fixed output offsets until the tag is sealed.
#[derive(Default)]
struct Attributes {
    /// Namespace URI and emitted local name range in insertion order.
    names: Vec<(String, core::ops::Range<usize>)>,

    /// Prefixes introduced by QName-valued scalars on this tag.
    scalar_prefixes: Vec<String>,

    /// One-based name positions. Empty on small tags or after probe exhaustion.
    slots: Vec<usize>,
}

impl Attributes {
    fn clear(&mut self) {
        self.names.clear();
        self.scalar_prefixes.clear();
        self.slots.clear();
    }

    /// Reserve the next position only after ruling out an exact duplicate.
    fn check(&mut self, out: &[u8], name: Name<'_>) -> Result<(), K> {
        let names = &self.names;
        let count = names.len();
        let duplicate = |i: usize| {
            let (uri, range) = &names[i];
            &out[range.clone()] == name.local.as_bytes() && uri == name.namespace
        };

        // Grow at half capacity. Rebuild only when crossing a size boundary.
        if (count == 16 && self.slots.is_empty()) || (count > 16 && count == self.slots.len() / 2) {
            self.slots.clear();
            self.slots.resize(count * 4, 0);
            for (i, (_, range)) in names.iter().enumerate() {
                if !Self::insert(&mut self.slots, &out[range.clone()], i, |_| false)? {
                    self.slots.clear();
                    break;
                }
            }
        }
        if !self.slots.is_empty() {
            if Self::insert(&mut self.slots, name.local.as_bytes(), count, duplicate)? {
                return Ok(());
            }
            self.slots.clear();
        }
        if (0..count).any(duplicate) {
            return Err(K::Duplicate);
        }
        Ok(())
    }

    /// A collision never establishes identity. Fall back to scanning the whole
    /// tag if a name cannot be placed within twelve probes.
    fn insert(
        slots: &mut [usize],
        local: &[u8],
        position: usize,
        duplicate: impl Fn(usize) -> bool,
    ) -> Result<bool, K> {
        // FNV-1a spreads numbered local names across the low bits of the table index.
        let mut hash = local.iter().fold(2_166_136_261usize, |h, &b| {
            (h ^ usize::from(b)).wrapping_mul(16_777_619)
        });
        for step in 1..=12 {
            let slot = &mut slots[hash & (slots.len() - 1)];
            if *slot == 0 {
                *slot = position + 1;
                return Ok(true);
            }
            if duplicate(*slot - 1) {
                return Err(K::Duplicate);
            }
            hash = hash.wrapping_add(step);
        }
        Ok(false)
    }
}

/// Writes a single document to a caller-owned buffer, appending to existing bytes.
/// Generated prefixes are scoped to their declaring tag.
pub struct Writer<'a> {
    /// Reusable storage for the sole pending start tag.
    attributes: Attributes,

    /// Last explicit URI match in the immutable writer settings.
    recent: Option<usize>,

    /// Output settings.
    pub(crate) options: Cow<'a, Encoder>,

    /// Breaks in output order. An opening break links to its previous sibling
    /// until the parent closes and assigns a depth to all its children.
    breaks: Vec<(usize, usize)>,

    /// Absolute end of the current output part. Unrestricted for ordinary documents.
    pub(crate) limit: usize,

    /// Output storage.
    out: &'a mut Vec<u8>,

    /// Open element stack.
    stack: Vec<Frame>,

    /// The root was already started.
    root: bool,
}

pub(crate) fn escape(out: &mut Vec<u8>, s: &str, attr: bool) {
    if attr {
        escape_value::<true>(out, s.as_bytes());
    } else {
        escape_value::<false>(out, s.as_bytes());
    }
}

/// Minimum clean run worth copying separately from an escaped region.
const EDGE: usize = 16;

fn needs_escape<const ATTR: bool>(block: &[u8]) -> bool {
    crate::any_byte(block, |b| {
        matches!(b, b'&' | b'<' | b'>' | b'\r') || ATTR && matches!(b, b'"' | b'\n' | b'\t')
    })
}

fn escape_value<const ATTR: bool>(out: &mut Vec<u8>, bytes: &[u8]) {
    // Short fields have little room for a clean edge on either side.
    if bytes.len() < 2 * EDGE {
        return escape_bytes::<ATTR>(out, bytes);
    }
    out.reserve(bytes.len());

    // Recheck each block independently so sparse input immediately returns
    // to bulk copying after a dense run of escapes.
    let (blocks, tail) = bytes.as_chunks::<{ crate::SCAN_BLOCK }>();
    for block in blocks {
        if needs_escape::<ATTR>(block) {
            escape_edges::<ATTR>(out, block);
        } else {
            out.extend_from_slice(block);
        }
    }
    if !tail.is_empty() {
        if needs_escape::<ATTR>(tail) {
            escape_edges::<ATTR>(out, tail);
        } else {
            out.extend_from_slice(tail);
        }
    }
}

/// Copy clean edges of a known dirty block. Only ASCII bytes need escaping,
/// so the copied regions may end inside a UTF-8 scalar.
#[inline(never)]
fn escape_edges<const ATTR: bool>(out: &mut Vec<u8>, block: &[u8]) {
    let mut start = 0;
    let mut end = block.len();
    while start + EDGE < end && !needs_escape::<ATTR>(&block[start..start + EDGE]) {
        start += EDGE;
    }
    while start + EDGE < end && !needs_escape::<ATTR>(&block[end - EDGE..end]) {
        end -= EDGE;
    }
    if start != 0 {
        out.extend_from_slice(&block[..start]);
    }
    escape_bytes::<ATTR>(out, &block[start..end]);
    if end != block.len() {
        out.extend_from_slice(&block[end..]);
    }
}

/// Subtract serialized bytes before copying a namespace into a detached
/// subtree. Keep this cold calculation out of the writer's escape loop.
pub(crate) fn charge_attribute(value: &str, budget: usize) -> Option<usize> {
    charge_escape(value, budget, true)
}

/// Check the exact expanded length only when a worst-case escape could overflow.
pub(crate) fn charge_escape(value: &str, budget: usize, attr: bool) -> Option<usize> {
    value.bytes().try_fold(budget, |left, b| {
        left.checked_sub(match b {
            b'&' | b'\r' => 5,
            b'<' | b'>' => 4,
            b'\t' if attr => 4,
            b'\n' if attr => 5,
            b'"' if attr => 6,
            _ => 1,
        })
    })
}

fn escape_bytes<const ATTR: bool>(out: &mut Vec<u8>, bytes: &[u8]) {
    for &b in bytes {
        if b == b'&' {
            out.extend_from_slice(b"&amp;");
            continue;
        }

        // Letters and multibyte UTF-8 never require a text escape.
        if !ATTR && b > b'>' {
            out.push(b);
            continue;
        }
        match b {
            b'<' => out.extend_from_slice(b"&lt;"),
            b'>' => out.extend_from_slice(b"&gt;"),
            b'"' if ATTR => out.extend_from_slice(b"&quot;"),
            b'\r' => out.extend_from_slice(b"&#13;"),
            b'\n' if ATTR => out.extend_from_slice(b"&#10;"),
            b'\t' if ATTR => out.extend_from_slice(b"&#9;"),
            _ => out.push(b),
        }
    }
}

/// Require room for a fixed part and optionally an escaped value before writing.
#[inline]
fn fit(at: usize, limit: usize, fixed: usize, escaped: &str, attr: bool) -> Result<(), Error> {
    if limit == usize::MAX {
        return Ok(());
    }
    if let Some(left) = limit.checked_sub(at).and_then(|n| n.checked_sub(fixed))
        && (escaped.len() <= left / 6 || charge_escape(escaped, left, attr).is_some())
    {
        return Ok(());
    }
    Err(Error {
        kind: K::Limit,
        offset: at,
    })
}

/// Small prefix lists are faster to scan than to sort and binary search.
const LINEAR_PREFIX_LIMIT: usize = 8;

impl<'a> Writer<'a> {
    /// Append a new document.
    #[must_use]
    pub fn new(out: &'a mut Vec<u8>) -> Self {
        Self::configured(out, Cow::Owned(Encoder::default()))
    }
    #[inline]
    pub(crate) fn configured(out: &'a mut Vec<u8>, options: Cow<'a, Encoder>) -> Self {
        if options.declaration {
            out.extend_from_slice(br#"<?xml version="1.0" encoding="UTF-8"?>"#);
            if options.indent > 0 {
                out.push(b'\n');
            }
        }
        Self {
            limit: usize::MAX,
            attributes: Attributes::default(),
            recent: None,
            options,
            breaks: Vec::new(),
            out,
            stack: Vec::new(),
            root: false,
        }
    }
    pub(crate) fn replay(&mut self, bytes: &[u8]) -> Result<(), Error> {
        // Protocol checks do not change an archived document's spelling.
        let unchanged = Encoder {
            validation: self.options.validation,
            ..Encoder::default()
        };
        if self.root || *self.options != unchanged {
            return Err(self.error(K::State));
        }
        self.root = true;
        self.out.extend_from_slice(bytes);
        Ok(())
    }
    // Only the capture adapter supplies validated XML fragments.
    pub(crate) fn restore_tag(
        &mut self,
        tag: &str,
        attrs: &[u8],
        body: &[u8],
    ) -> Result<(), Error> {
        if self.stack.len() == 1 && self.options.prefixes.iter().any(|p| p.root) {
            return Err(self.error(K::State));
        }
        let Some(f) = self.stack.last_mut().filter(|f| {
            f.origin != Origin::Restored && f.attrs_end == 0 && self.attributes.names.is_empty()
        }) else {
            return Err(self.error(K::State));
        };
        fit(
            f.offset + 1,
            self.limit,
            tag.len()
                .saturating_add(attrs.len())
                .saturating_add(body.len())
                .saturating_add(usize::from(!body.is_empty())),
            "",
            false,
        )?;
        self.out.truncate(f.offset + 1);
        f.origin = Origin::Restored;
        f.name_end = f.offset + 1 + tag.len();
        f.binding = Box::default();
        f.scope = None;
        self.out.extend_from_slice(tag.as_bytes());
        self.out.extend_from_slice(attrs);
        if !body.is_empty() {
            self.seal::<true>()?;
            self.out.extend_from_slice(body);
        }
        Ok(())
    }
    fn error(&self, kind: K) -> Error {
        Error {
            kind,
            offset: self.out.len(),
        }
    }
    fn validate(&self, n: Name<'_>) -> Result<(), Error> {
        if !ncname(n.local) {
            return Err(self.error(K::Name));
        }
        if n.namespace == XMLNS || crate::invalid_character(n.namespace).is_some() {
            return Err(self.error(K::Namespace));
        }
        Ok(())
    }

    /// Specialize ordinary writes so they pay no per-token quota checks.
    fn budget<const BOUNDED: bool>(&self) -> usize {
        if BOUNDED { self.limit } else { usize::MAX }
    }

    fn seal<const BOUNDED: bool>(&mut self) -> Result<(), Error> {
        if let Some(f) = self.stack.last_mut().filter(|f| f.attrs_end == 0) {
            fit(
                self.out.len(),
                if BOUNDED { self.limit } else { usize::MAX },
                1,
                "",
                false,
            )?;
            self.out.push(b'>');
            f.attrs_end = self.out.len() - 1;
            self.attributes.clear();
        }
        Ok(())
    }
    fn binding<const BOUNDED: bool>(
        out: &mut Vec<u8>,
        limit: usize,
        prefix: &str,
        ns: &str,
    ) -> Result<(), Error> {
        fit(
            out.len(),
            if BOUNDED { limit } else { usize::MAX },
            10 + prefix.len(),
            ns,
            true,
        )?;
        out.extend_from_slice(b" xmlns:");
        out.extend_from_slice(prefix.as_bytes());
        out.extend_from_slice(b"=\"");
        escape(out, ns, true);
        out.push(b'"');
        Ok(())
    }

    /// The selector and every possible prefix are validated `NCNames`. Reserve
    /// the attribute before appending either component, without a joined string.
    pub(crate) fn write_selector<const BOUNDED: bool>(
        &mut self,
        label: Name<'_>,
    ) -> Result<(), crate::EncodeError> {
        // Restored ancestors may shadow the configured document bindings.
        let root = self
            .stack
            .last()
            .filter(|f| f.origin == Origin::Generated)
            .and_then(|_| {
                self.options
                    .prefixes
                    .iter()
                    .position(|p| p.root && p.uri == label.namespace)
            });
        let attr = Name::new(crate::XSI, "type");
        let mut plan;
        let local;
        let (prefix, pending) = if let Some(index) = root {
            self.begin_attribute::<BOUNDED>(attr)?;
            (self.options.prefixes[index].name.as_str(), Vec::new())
        } else {
            plan = self.value_namespaces();
            local = plan.choose(&self.options, label.namespace)?;
            self.begin_attribute::<BOUNDED>(attr)?;
            (local.as_str(), plan.pending)
        };
        fit(
            self.out.len(),
            self.budget::<BOUNDED>(),
            prefix.len() + usize::from(!prefix.is_empty()) + label.local.len() + 1,
            "",
            false,
        )?;
        if !prefix.is_empty() {
            self.out.extend_from_slice(prefix.as_bytes());
            self.out.push(b':');
        }
        self.out.extend_from_slice(label.local.as_bytes());
        self.out.push(b'"');
        if !pending.is_empty() {
            self.declare_values(pending)?;
        }
        Ok(())
    }

    pub(crate) fn value_namespaces(&self) -> crate::qname::Plan {
        let mut plan = crate::qname::Plan::default();
        plan.open = self
            .stack
            .last()
            .is_some_and(|f| f.attrs_end == 0 && f.origin != Origin::Restored);
        // Only contextual values inspect declarations. The writer already
        // owns the validated assignments, including any restored start tags.
        for frame in &self.stack {
            let end = if frame.attrs_end == 0 {
                self.out.len()
            } else {
                frame.attrs_end
            };
            let attrs =
                core::str::from_utf8(&self.out[frame.name_end..end]).expect("UTF-8 start tag");
            plan.restore(attrs);
        }
        // An attribute written later can shadow an inherited generated prefix
        // or restore a preferred prefix to a different URI on this very tag.
        if plan.open {
            plan.active.retain(|p, uri| {
                self.options
                    .prefixes
                    .iter()
                    .find(|b| b.name == *p)
                    .map_or_else(|| !crate::qname::attribute_prefix(p), |b| b.uri == *uri)
            });
        }
        plan
    }
    pub(crate) fn declare_values(
        &mut self,
        bindings: crate::qname::Declarations,
    ) -> Result<(), Error> {
        for (p, uri) in bindings {
            // A namespaced attribute may just have emitted this preference.
            if self
                .options
                .prefixes
                .iter()
                .any(|b| b.name == p && b.uri == uri)
                && self.attributes.names.iter().any(|a| a.0 == uri)
            {
                continue;
            }
            Self::binding::<true>(self.out, self.limit, &p, &uri)?;
            self.attributes.scalar_prefixes.push(p);
        }
        Ok(())
    }

    fn preferred<'p>(
        options: &'p Encoder,
        recent: &mut Option<usize>,
        ns: &str,
    ) -> Option<&'p Prefix> {
        let prefixes = &options.prefixes;
        let index = recent.filter(|&i| prefixes[i].uri == ns).or_else(|| {
            if prefixes.len() <= LINEAR_PREFIX_LIMIT {
                prefixes.iter().position(|p| p.uri == ns)
            } else {
                prefixes.binary_search_by(|p| p.uri.as_str().cmp(ns)).ok()
            }
        })?;
        *recent = Some(index);
        Some(&prefixes[index])
    }

    fn element_prefix<'p>(options: &'p Encoder, preferred: Option<&'p Prefix>) -> Cow<'p, str> {
        if let Some(prefix) = preferred {
            return Cow::Borrowed(&prefix.name);
        }
        let mut prefix = Cow::Borrowed("n");
        while options.prefixes.iter().any(|p| p.name == prefix) {
            prefix.to_mut().push('_');
        }
        prefix
    }

    fn inherits(&self, mut scope: Option<NonZeroUsize>, prefix: &str, ns: &str) -> bool {
        while let Some(depth) = scope {
            let index = depth.get() - 1;
            let frame = &self.stack[index];
            if self.out[frame.offset + 1..frame.name_end]
                .strip_prefix(prefix.as_bytes())
                .is_some_and(|tail| tail.starts_with(b":"))
            {
                return frame.binding.as_ref() == ns;
            }
            scope = index.checked_sub(1).and_then(|i| self.stack[i].scope);
        }
        false
    }

    /// Open a child or the document root.
    /// # Errors
    /// Rejects invalid names and multiple roots.
    pub fn start<'n>(&mut self, name: impl Into<Name<'n>>) -> Result<(), Error> {
        self.open::<false>(name.into())
    }

    fn open<const BOUNDED: bool>(&mut self, n: Name<'_>) -> Result<(), Error> {
        self.validate(n)?;
        if self.root && self.stack.is_empty() {
            return Err(self.error(K::State));
        }
        self.root = true;
        self.seal::<BOUNDED>()?;
        self.open_sealed::<BOUNDED>(n)
    }

    /// Open a validated name after root checks and sealing the parent.
    fn open_sealed<const BOUNDED: bool>(&mut self, n: Name<'_>) -> Result<(), Error> {
        let offset = self.out.len();
        let mut binding = Box::<str>::default();
        let mut scope = self.stack.last().and_then(|f| f.scope);
        let origin = match self.stack.last() {
            Some(parent) if parent.origin != Origin::Generated => Origin::BelowRestored,
            _ => Origin::Generated,
        };

        // The first lookup precedes sorting so declarations retain caller order.
        let preferred = if matches!(n.namespace, "" | XML) {
            None
        } else if self.stack.is_empty() {
            self.options.prefixes.iter().find(|p| p.uri == n.namespace)
        } else {
            Self::preferred(&self.options, &mut self.recent, n.namespace)
        };
        let prefix = match n.namespace {
            "" => Cow::Borrowed(""),
            XML => Cow::Borrowed("xml"),
            _ => Self::element_prefix(&self.options, preferred),
        };
        fit(
            offset,
            self.budget::<BOUNDED>(),
            1 + prefix.len() + usize::from(!prefix.is_empty()) + n.local.len(),
            "",
            false,
        )?;
        // A fresh document with explicit root bindings otherwise grows once
        // for the name and again for each URI. Reserve the known minimum.
        if !BOUNDED && self.stack.is_empty() && !self.options.prefixes.is_empty() {
            let mut size = 2 + n.local.len() + prefix.len() + usize::from(!prefix.is_empty());
            for p in &self.options.prefixes {
                if p.root {
                    size = size.saturating_add(10 + p.name.len() + p.uri.len());
                }
            }
            self.out
                .try_reserve(size)
                .map_err(|_| self.error(K::Limit))?;
        }
        self.out.push(b'<');
        if !prefix.is_empty() {
            self.out.extend_from_slice(prefix.as_bytes());
            self.out.push(b':');
        }
        self.out.extend_from_slice(n.local.as_bytes());
        let name_end = self.out.len();
        if self.stack.is_empty() {
            for p in &self.options.prefixes {
                if p.root {
                    Self::binding::<BOUNDED>(self.out, self.limit, &p.name, &p.uri)?;
                }
            }
        }
        if !matches!(n.namespace, "" | XML)
            && !preferred.is_some_and(|p| p.root && origin == Origin::Generated)
            && !self.inherits(scope, &prefix, n.namespace)
        {
            Self::binding::<BOUNDED>(self.out, self.limit, &prefix, n.namespace)?;
            binding = n.namespace.into();
            scope = NonZeroUsize::new(self.stack.len() + 1);
        }
        if self.stack.is_empty() && self.options.prefixes.len() > LINEAR_PREFIX_LIMIT {
            self.options
                .to_mut()
                .prefixes
                .sort_unstable_by(|a, b| a.uri.cmp(&b.uri));
        }
        if self.options.indent > 0
            && let Some(parent) = self.stack.last_mut()
        {
            self.breaks.push((offset, parent.last_child));
            parent.last_child = self.breaks.len();
        }
        self.stack.push(Frame {
            offset,
            last_child: 0,
            mixed: false,
            name_end,
            binding,
            scope,
            origin,
            attrs_end: 0,
        });
        Ok(())
    }

    /// Append an ordinary attribute before any children or text.
    /// # Errors
    /// Rejects invalid, reserved, duplicate or misplaced attributes.
    pub fn attribute<'n>(&mut self, name: impl Into<Name<'n>>, value: &str) -> Result<(), Error> {
        self.write_attribute::<false>(name.into(), value)
    }

    fn write_attribute<const BOUNDED: bool>(
        &mut self,
        n: Name<'_>,
        value: &str,
    ) -> Result<(), Error> {
        self.validate(n)?;
        if n.namespace.is_empty() && n.local == "xmlns" {
            return Err(self.error(K::Namespace));
        }
        // Short attributes avoid the setup cost of a block scan.
        let invalid = if value.len() < 16 {
            !value.chars().all(character)
        } else {
            crate::invalid_character(value).is_some()
        };
        if invalid {
            return Err(self.error(K::Character));
        }
        self.begin_attribute::<BOUNDED>(n)?;
        fit(self.out.len(), self.budget::<BOUNDED>(), 1, value, true)?;
        escape(self.out, value, true);
        self.out.push(b'"');
        Ok(())
    }

    /// Reserve a validated attribute and write through the opening quote.
    fn begin_attribute<const BOUNDED: bool>(&mut self, n: Name<'_>) -> Result<(), Error> {
        let Some(f) = self
            .stack
            .last_mut()
            .filter(|f| f.attrs_end == 0 && f.origin != Origin::Restored)
        else {
            return Err(self.error(K::State));
        };
        self.attributes.check(self.out, n).map_err(|kind| Error {
            kind,
            offset: self.out.len(),
        })?;
        match n.namespace {
            "" => self.out.push(b' '),
            XML => self.out.extend_from_slice(b" xml:"),
            ns => {
                let mut generated;
                let prefix =
                    if let Some(binding) = Self::preferred(&self.options, &mut self.recent, ns) {
                        let preferred = binding.name.as_str();
                        let on_element = self.out[f.offset + 1..f.name_end]
                            .strip_prefix(preferred.as_bytes())
                            .is_some_and(|rest| rest.starts_with(b":"));
                        let declared = (binding.root && f.origin == Origin::Generated)
                            || on_element
                            || self.attributes.names.iter().any(|a| a.0 == ns);
                        if !declared
                            && !self
                                .attributes
                                .scalar_prefixes
                                .iter()
                                .any(|p| p == preferred)
                        {
                            Self::binding::<BOUNDED>(self.out, self.limit, preferred, ns)?;
                        }
                        preferred
                    } else {
                        generated = format!("a{}", self.attributes.names.len() + 1);
                        while self.options.prefixes.iter().any(|p| p.name == generated) {
                            generated.push('_');
                        }
                        Self::binding::<BOUNDED>(self.out, self.limit, &generated, ns)?;
                        &generated
                    };
                fit(
                    self.out.len(),
                    self.budget::<BOUNDED>(),
                    prefix.len() + 2,
                    "",
                    false,
                )?;
                self.out.push(b' ');
                self.out.extend_from_slice(prefix.as_bytes());
                self.out.push(b':');
            }
        }
        let start = self.out.len();
        fit(
            start,
            self.budget::<BOUNDED>(),
            n.local.len() + 2,
            "",
            false,
        )?;
        self.attributes
            .names
            .push((n.namespace.into(), start..start + n.local.len()));
        self.out.extend_from_slice(n.local.as_bytes());
        self.out.extend_from_slice(b"=\"");
        Ok(())
    }

    pub(crate) fn validated_text(&mut self, text: &str) -> Result<(), Error> {
        if self.stack.is_empty() {
            return Err(self.error(K::State));
        }
        if let Some(frame) = self.stack.last_mut() {
            frame.mixed = true;
        }
        self.seal::<true>()?;
        if self.limit != usize::MAX {
            let extra = if self.out.ends_with(b"\r") && text.starts_with('\n') {
                4
            } else if (self.out.ends_with(b"]]") && text.starts_with('>'))
                || (self.out.ends_with(b"]") && text.starts_with("]>"))
            {
                3
            } else {
                0
            };
            fit(self.out.len(), self.limit, text.len() + extra, "", false)?;
        }
        append_lexical(self.out, text);
        Ok(())
    }

    /// Write escaped character data.
    /// # Errors
    /// Rejects invalid characters or text outside an element.
    pub fn text(&mut self, text: &str) -> Result<(), Error> {
        self.write_text::<false>(text)
    }

    fn write_text<const BOUNDED: bool>(&mut self, text: &str) -> Result<(), Error> {
        if self.stack.is_empty() {
            return Err(self.error(K::State));
        }
        if crate::invalid_character(text).is_some() {
            return Err(self.error(K::Character));
        }
        if let Some(frame) = self.stack.last_mut() {
            frame.mixed = true;
        }
        self.seal::<BOUNDED>()?;
        if self.out.ends_with(b"\r") && text.starts_with('\n') {
            fit(
                self.out.len(),
                self.budget::<BOUNDED>(),
                5,
                &text[1..],
                false,
            )?;
            self.out.extend_from_slice(b"&#10;");
            escape(self.out, &text[1..], false);
        } else {
            fit(self.out.len(), self.budget::<BOUNDED>(), 0, text, false)?;
            escape(self.out, text, false);
        }
        Ok(())
    }

    /// Close the most recent element.
    /// # Errors
    /// Rejects an unmatched end.
    pub fn end(&mut self) -> Result<(), Error> {
        self.close::<false>()
    }

    fn close<const BOUNDED: bool>(&mut self) -> Result<(), Error> {
        let f = self.stack.pop().ok_or_else(|| self.error(K::State))?;
        if f.attrs_end == 0 {
            self.attributes.clear();
        }
        if f.last_child != 0 {
            self.resolve_indentation(&f);
        }
        if f.attrs_end == 0 && !self.options.expand {
            fit(self.out.len(), self.budget::<BOUNDED>(), 2, "", false)?;
            self.out.extend_from_slice(b"/>");
        } else {
            fit(
                self.out.len(),
                self.budget::<BOUNDED>(),
                f.name_end - f.offset + 2 + usize::from(f.attrs_end == 0),
                "",
                false,
            )?;
            if f.attrs_end == 0 {
                self.out.push(b'>');
            }
            self.out.extend_from_slice(b"</");
            self.out.extend_from_within(f.offset + 1..f.name_end);
            self.out.push(b'>');
        }
        Ok(())
    }

    /// Visit only direct children so mixed content preserves nested layout.
    /// Every opening break is resolved once, regardless of document depth.
    #[inline(never)]
    fn resolve_indentation(&mut self, frame: &Frame) {
        let depth = self.stack.len();
        let child_depth = if frame.mixed { CANCELLED } else { depth + 1 };
        let mut next = frame.last_child;
        while next != 0 {
            next = core::mem::replace(&mut self.breaks[next - 1].1, child_depth);
        }
        if !frame.mixed {
            self.breaks.push((self.out.len(), depth));
        }
    }

    /// Release the output buffer after checking document completeness.
    /// # Errors
    /// Requires one closed root.
    #[inline]
    pub fn finish(mut self) -> Result<(), Error> {
        if self.root && self.stack.is_empty() {
            if self.breaks.is_empty() {
                return Ok(());
            }
            self.layout()
        } else {
            Err(self.error(K::Incomplete))
        }
    }

    /// Resolve deferred breaks within a completed document or a single record.
    fn layout(&mut self) -> Result<(), Error> {
        if self.breaks.is_empty() {
            return Ok(());
        }
        self.breaks.retain(|&(_, depth)| depth != CANCELLED);
        let width = usize::from(self.options.indent);
        let mut source = self.out.len();
        let mut dest = source;
        for &(_, depth) in &self.breaks {
            dest = depth
                .checked_mul(width)
                .and_then(|n| n.checked_add(1))
                .and_then(|n| dest.checked_add(n))
                .filter(|&n| n <= self.limit)
                .ok_or_else(|| self.error(K::Limit))?;
        }

        // All insertions move bytes to the right. Expand from the end so
        // the unread prefix stays intact, including any wrapper start tags.
        self.out.resize(dest, 0);
        for (at, depth) in self.breaks.drain(..).rev() {
            dest -= source - at;
            self.out.copy_within(at..source, dest);
            source = at;
            let spaces = width * depth;
            self.out[dest - spaces..dest].fill(b' ');
            dest -= spaces + 1;
            self.out[dest] = b'\n';
        }
        Ok(())
    }
}

// Escaping a leading greater-than sign keeps adjacent character data from
// spelling the forbidden CDATA terminator across separate writer calls.
pub(crate) fn append_lexical(out: &mut Vec<u8>, text: &str) {
    if out.ends_with(b"\r") && text.starts_with('\n') {
        out.extend_from_slice(b"&#10;");
        out.extend_from_slice(&text.as_bytes()[1..]);
    } else if out.ends_with(b"]]") && text.starts_with('>') {
        out.extend_from_slice(b"&gt;");
        out.extend_from_slice(&text.as_bytes()[1..]);
    } else if out.ends_with(b"]") && text.starts_with("]>") {
        out.extend_from_slice(b"]&gt;");
        out.extend_from_slice(&text.as_bytes()[2..]);
    } else {
        out.extend_from_slice(text.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_text_cancels_only_direct_children_in_ordered_layout() {
        let mut out = b"header:".to_vec();
        let mut writer = Writer::configured(&mut out, Cow::Owned(Encoder::new().indent(2)));
        writer.start("r").unwrap();
        writer.start("mixed").unwrap();
        writer.start("nested").unwrap();
        for child in ["first", "last"] {
            writer.start(child).unwrap();
            writer.end().unwrap();
        }
        writer.end().unwrap();
        writer.text(" & ").unwrap();
        writer.start("inline").unwrap();
        writer.end().unwrap();
        writer.end().unwrap();
        writer.start("plain").unwrap();
        writer.start("item").unwrap();
        writer.end().unwrap();
        writer.end().unwrap();
        writer.end().unwrap();
        assert!(writer.breaks.windows(2).all(|p| p[0].0 < p[1].0));
        writer.finish().unwrap();
        assert_eq!(
            out,
            br"header:<r>
  <mixed><nested>
      <first/>
      <last/>
    </nested> &amp; <inline/></mixed>
  <plain>
    <item/>
  </plain>
</r>"
        );
    }

    fn check_escaping(text: &str) {
        for attr in [false, true] {
            let mut expected = String::from("prefix");
            for c in text.chars() {
                match c {
                    '&' => expected.push_str("&amp;"),
                    '<' => expected.push_str("&lt;"),
                    '>' => expected.push_str("&gt;"),
                    '\r' => expected.push_str("&#13;"),
                    '"' if attr => expected.push_str("&quot;"),
                    '\n' if attr => expected.push_str("&#10;"),
                    '\t' if attr => expected.push_str("&#9;"),
                    _ => expected.push(c),
                }
            }
            let mut actual = b"prefix".to_vec();
            escape(&mut actual, text, attr);
            assert_eq!(actual, expected.as_bytes());
            let length = actual.len() - b"prefix".len();
            assert_eq!(charge_escape(text, length, attr), Some(0));
            assert_eq!(charge_escape(text, length - 1, attr), None);
        }
    }

    #[test]
    fn escaped_edges_preserve_split_utf8_and_all_special_bytes() {
        for offset in 0..=crate::SCAN_BLOCK {
            let mut text = "a".repeat(offset);
            text.push_str("📡測<&>\"\t\r\n'");
            check_escaping(&text);
            text.push_str(&"b".repeat(crate::SCAN_BLOCK));
            check_escaping(&text);
        }
        for len in [1, 15, 16, 17, 31, 32, 33, 40, 41, 255, 256, 257] {
            check_escaping(&"&".repeat(len));
            check_escaping(&("x".repeat(len - 1) + "<"));
        }
    }

    #[test]
    fn dense_and_sparse_blocks_preserve_spelling_across_transitions() {
        let dense = "&".repeat(crate::SCAN_BLOCK);
        let clean = "x".repeat(crate::SCAN_BLOCK);
        let sparse = "x".repeat(crate::SCAN_BLOCK - 1) + "<";
        for count in [1, 7, 8, 9, 16] {
            let mut text = dense.repeat(count);
            text.push_str(&sparse.repeat(17));
            text.push_str(&dense);
            text.push_str(&clean);
            text.push_str(&sparse);
            text.push_str("測&");
            check_escaping(&text);
        }
        for burst in ["<>&", "測<&>abc", "&amp;&#13;"] {
            check_escaping(&(clean.clone() + &burst.repeat(crate::SCAN_BLOCK)));
        }
    }

    #[test]
    fn detached_attribute_budget_matches_writer_at_each_boundary() {
        let mut output = Vec::new();
        for ch in (0..=127)
            .filter_map(char::from_u32)
            .filter(|c| character(*c))
            .chain(['Δ', '測', '📡'])
        {
            for n in [0, 31, 255, 256] {
                let mut text = "a".repeat(n);
                text.push(ch);
                output.clear();
                escape(&mut output, &text, true);
                assert_eq!(
                    charge_attribute(&text, output.len()),
                    Some(0),
                    "{ch:?} at {n}"
                );
                assert_eq!(charge_attribute(&text, output.len() - 1), None);
            }
        }
    }
}
