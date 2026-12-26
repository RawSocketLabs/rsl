//! Document metadata lives independently of the decoded domain value.
use crate::{
    Attribute, Element, ElementWriter, EncodeError, Fidelity, Match, Name, Tag, Writer, XmlElement,
    XmlEncode,
};
use alloc::{borrow::Cow, boxed::Box, collections::BTreeSet, rc::Rc, string::String, vec::Vec};
use core::ops::Deref;

/// One component of a path from the document root to an extension's owner.
#[derive(Debug, Clone)]
pub struct PathStep<'a> {
    /// Original spelling and expanded name.
    pub tag: Tag<'a>,

    /// Zero-based position among all child elements, zero for the root.
    pub position: usize,
}

/// The two independent extension channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionKind {
    /// Ordinary, non-namespace attribute.
    Attribute,

    /// Entire unknown child subtree.
    Element,
}

/// Unmodeled XML in its original context.
#[derive(Debug)]
pub struct Extension<'a> {
    /// Owner path, including the document root.
    pub owner: Rc<[PathStep<'a>]>,

    /// Original name.
    pub tag: Tag<'a>,

    /// Which position space this entry uses.
    pub kind: ExtensionKind,

    /// Zero-based index among ordinary attributes or child elements.
    pub position: usize,

    /// Original assignment or complete element.
    pub raw: &'a str,

    /// The innermost declarations are present in the raw fragment.
    declares: bool,

    /// Namespace declarations in scope, outermost first.
    context: Context<'a>,
}
impl Extension<'_> {
    /// Expanded name of this attribute or child.
    #[must_use]
    pub fn name(&self) -> Name<'_> {
        self.tag.name()
    }

    /// Detach a child subtree with all inherited prefix bindings restored.
    /// Attribute assignments alone are not XML documents.
    #[must_use]
    pub fn element_xml(&self) -> Option<String> {
        if self.kind != ExtensionKind::Element {
            return None;
        }
        let split = self.tag.qualified.len() + 1;
        let mut bytes = self.raw.as_bytes()[..split].to_vec();
        let mut seen = BTreeSet::new();
        let mut context = self.context.as_deref();
        let mut local = self.declares;
        while let Some(scope) = context {
            for (prefix, uri) in &scope.local {
                if !seen.insert(*prefix) || local {
                    continue;
                }
                crate::replay::binding(&mut bytes, prefix, uri);
            }
            local = false;
            context = scope.parent.as_deref();
        }
        bytes.extend_from_slice(&self.raw.as_bytes()[split..]);
        String::from_utf8(bytes).ok()
    }

    /// Find the effective namespace binding, using "" for the default namespace.
    #[must_use]
    pub fn namespace(&self, prefix: &str) -> Option<&str> {
        namespace(&self.context, prefix)
    }
}

/// Retained entries in document order.
pub type Extensions<'a> = [Extension<'a>];

pub(crate) type Context<'a> = Option<Rc<Bindings<'a>>>;
/// Resolve an effective binding in an immutable captured scope.
pub(crate) fn namespace<'a>(context: &'a Context<'_>, prefix: &str) -> Option<&'a str> {
    if prefix == "xml" {
        return Some(crate::XML);
    }
    let mut context = context.as_deref();
    while let Some(scope) = context {
        if let Some((_, uri)) = scope.local.iter().find(|(p, _)| *p == prefix) {
            return Some(uri);
        }
        context = scope.parent.as_deref();
    }
    None
}

/// Share inherited declarations across repeated siblings.
#[derive(Debug)]
pub(crate) struct Bindings<'a> {
    /// Inherited scope.
    pub parent: Context<'a>,

    /// Declarations introduced by this start tag.
    pub local: Vec<(&'a str, crate::reader::Uri<'a>)>,
}

/// A modeled start tag and the source data needed to merge its contents.
#[derive(Debug)]
pub(crate) struct Node<'a> {
    /// Source name.
    pub tag: Tag<'a>,

    /// Index among child elements.
    pub position: usize,

    /// Owner path shared by all indexed extensions at this level.
    path: Option<Rc<[PathStep<'a>]>>,

    /// This tag introduces a namespace scope.
    pub declares: bool,

    /// Effective namespace scope.
    pub context: Context<'a>,

    /// Source position, assignment and whether the model claimed it.
    pub attributes: Vec<(usize, Attribute<'a>, bool)>,

    /// Modeled and preserved children in source order.
    pub children: Vec<Node<'a>>,

    /// Original scalar spelling if requested.
    pub text: Option<&'a str>,

    /// Local fidelity after inheritance and overrides.
    pub fidelity: Fidelity,

    /// Raw subtree for an unmatched child.
    pub unknown: Option<&'a str>,

    /// The input field has no matching output at this name.
    pub detached: bool,

    /// Preserve just the position of a renamed child, never its source bytes.
    pub replacement: Option<Box<Name<'static>>>,

    /// An extension would be lost if this owner disappeared.
    pub retained: bool,
}

impl Node<'_> {
    pub(crate) fn output_name(&self) -> Name<'_> {
        self.replacement
            .as_deref()
            .copied()
            .unwrap_or_else(|| self.tag.name())
    }

    /// Called only when a retained child would grow a full vector.
    fn reserve_child(&mut self, siblings: &[Node<'_>]) {
        let Some(previous) = siblings.last() else {
            return;
        };
        let width = previous.children.len();
        let len = self.children.len();
        match len {
            // Keep leaves allocation-free and avoid guessing wide rows on the first child.
            0 if (5..=8).contains(&width) && previous.tag.name() == self.tag.name() => {
                self.children.reserve_exact(width);
            }
            8 | 16 => {
                let [.., older, _] = siblings else { return };
                let earlier = older.children.len();

                // Both rows must have crossed this boundary. Allow one slot of
                // rounding for jitter, but leave larger jumps to Vec growth.
                if width > len
                    && earlier > len
                    && width.max(earlier) <= len + len / 2
                    && previous.tag.name() == self.tag.name()
                    && older.tag.name() == self.tag.name()
                {
                    let target = width.max(earlier).next_multiple_of(2);
                    self.children.reserve_exact(target - len);
                }
            }
            // A missed wide prediction rejoins ordinary growth. A previous
            // width of 5..=8 can instead produce e.g. 5 -> 10 -> 20.
            _ if len > 8 && !len.is_power_of_two() && width > 8 => {
                self.children.reserve_exact(len.next_power_of_two() - len);
            }
            _ => {}
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Capture<'a> {
    /// Remaining entry budget shared by all scopes.
    remaining: usize,

    /// In-progress modeled elements.
    pub stack: Vec<Node<'a>>,

    /// Unmatched content in completion order.
    entries: Vec<Extension<'a>>,
    pub fidelity: Fidelity,
}
impl<'a> Capture<'a> {
    pub(crate) fn new(remaining: usize) -> Self {
        Self {
            remaining,
            ..Self::default()
        }
    }

    pub(crate) fn open(
        &mut self,
        element: &Element<'a>,
        position: usize,
        local: &[(&'a str, crate::reader::Uri<'a>)],
    ) {
        let parent = self.stack.last();
        let inherited = || parent.and_then(|n| n.context.clone());
        let context = if local.is_empty() {
            inherited()
        } else {
            // Siblings share their parent scope. Reuse only a complete,
            // ordered match of the previous sibling's own declarations.
            let previous = parent
                .and_then(|n| n.children.last())
                .filter(|n| n.declares)
                .and_then(|n| n.context.as_ref())
                .filter(|scope| scope.local == local);
            Some(previous.cloned().unwrap_or_else(|| {
                Rc::new(Bindings {
                    parent: inherited(),
                    local: local.to_vec(),
                })
            }))
        };
        self.stack.push(Node {
            tag: element.tag.clone(),
            position,
            path: None,
            declares: !local.is_empty(),
            context,
            attributes: Vec::new(),
            children: Vec::new(),
            text: None,
            fidelity: Fidelity::Semantic,
            unknown: None,
            detached: false,
            replacement: None,
            retained: false,
        });
    }

    pub(crate) fn record(
        &mut self,
        tag: Tag<'a>,
        position: usize,
        raw: &'a str,
        kind: ExtensionKind,
        offset: usize,
    ) -> Result<(), crate::DecodeError> {
        self.remaining = self.remaining.checked_sub(1).ok_or(crate::Error {
            kind: crate::ErrorKind::Limit,
            offset,
        })?;
        let len = self.stack.len() - usize::from(kind == ExtensionKind::Element);
        let owner = if let Some(path) = &self.stack[len - 1].path {
            Rc::clone(path)
        } else {
            let path: Rc<[_]> = self.stack[..len]
                .iter()
                .map(|n| PathStep {
                    tag: n.tag.clone(),
                    position: n.position,
                })
                .collect();
            self.stack[len - 1].path = Some(Rc::clone(&path));
            path
        };
        let current = self.stack.last_mut().unwrap();
        current.retained = true;
        self.entries.push(Extension {
            owner,
            tag,
            position,
            raw,
            kind,
            declares: current.declares,
            context: current.context.clone(),
        });
        Ok(())
    }

    pub(crate) fn close(
        &mut self,
        attributes: Vec<(usize, Attribute<'a>, bool)>,
        fidelity: Fidelity,
        ignore: bool,
    ) {
        self.fidelity = self.fidelity.max(fidelity);
        let node = self.stack.last_mut().unwrap();
        node.attributes = attributes;
        node.fidelity = fidelity;
        if self.stack.len() > 1 {
            let node = self.stack.pop().unwrap();
            // Drop input-only spellings. Keep an orphaned extension owner
            // solely to report UnmatchedOwner during non-exact replay.
            if !ignore
                && (!node.detached || node.replacement.is_some() || node.retained)
                && self.fidelity != Fidelity::Exact
            {
                let (parent, ancestors) = self.stack.split_last_mut().unwrap();

                let len = parent.children.len();
                if len == parent.children.capacity()
                    && len < 32
                    && let Some(owner) = ancestors.last()
                {
                    parent.reserve_child(&owner.children);
                }
                parent.retained |= node.retained;
                parent.children.push(node);
            }
        }
    }
    pub(crate) fn finish<T>(mut self, value: T, input: &'a [u8]) -> Decoded<'a, T> {
        // Each entry starts at a distinct attribute or element in the source.
        self.entries.sort_unstable_by_key(|e| e.raw.as_ptr());
        let root = if self.fidelity == Fidelity::Preserved
            || (self.fidelity == Fidelity::Semantic && !self.entries.is_empty())
        {
            self.stack
                .pop()
                .filter(|root| !root.detached || root.retained)
        } else {
            None
        };
        Decoded {
            value,
            exact: (self.fidelity == Fidelity::Exact).then_some(input),
            fidelity: self.fidelity,
            entries: self.entries,
            root,
        }
    }
}

/// Immutable decoded value and its document-wide retention metadata.
#[derive(Debug)]
pub struct Decoded<'a, T> {
    /// Domain value.
    value: T,

    /// Complete document for exact replay.
    exact: Option<&'a [u8]>,

    /// Highest fidelity requested.
    fidelity: Fidelity,

    /// Document-wide extension index.
    entries: Vec<Extension<'a>>,

    /// Merge data for non-exact output when needed.
    root: Option<Node<'a>>,
}
impl<T> Deref for Decoded<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}
impl<'a, T> Decoded<'a, T> {
    /// Drop all capture metadata.
    pub fn into_inner(self) -> T {
        self.value
    }
    /// Unknown attributes and child elements in document order.
    #[must_use]
    pub fn extensions(&self) -> &Extensions<'a> {
        &self.entries
    }
    /// Highest fidelity requested anywhere in the document.
    #[must_use]
    pub fn fidelity(&self) -> Fidelity {
        self.fidelity
    }
    /// Original validated document, available only under exact fidelity.
    /// # Errors
    /// Reports unavailable bytes for semantic and preserved captures.
    pub fn as_bytes(&self) -> Result<&'a [u8], EncodeError> {
        self.exact.ok_or(EncodeError::Unavailable)
    }
}
impl<T: XmlElement> XmlElement for Decoded<'_, T> {
    fn element_name(&self) -> Name<'_> {
        self.value.element_name()
    }
    fn match_name(name: Name<'_>) -> Match {
        T::match_name(name)
    }
}
impl<T: XmlElement + XmlEncode> XmlEncode for Decoded<'_, T> {
    fn xml_encode(&self, out: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
        if self.exact.is_some() {
            return Err(EncodeError::ExactEmbedding);
        }
        match &self.root {
            Some(root) => crate::replay::contents(root, &self.value, out),
            None => self.value.xml_encode(out),
        }
    }
    fn encode_document(&self, out: &mut Writer<'_>) -> Result<(), EncodeError> {
        if let Some(bytes) = self.exact {
            return Ok(out.replay(bytes)?);
        }
        if self.root.is_none() {
            return self.value.encode_document(out);
        }
        out.element(self.element_name(), self)
    }
    fn encode_into(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        if let Some(bytes) = self.exact {
            out.extend_from_slice(bytes);
            return Ok(());
        }
        crate::Encoder::new().encode_into(self, out)
    }
    fn encode_slice(&self, out: &mut [u8]) -> Result<usize, EncodeError> {
        let bytes = self.output_bytes()?;
        out.get_mut(..bytes.len())
            .ok_or(EncodeError::InsufficientCapacity)?
            .copy_from_slice(&bytes);
        Ok(bytes.len())
    }
    fn to_bytes(&self) -> Result<Vec<u8>, EncodeError> {
        Ok(self.output_bytes()?.into_owned())
    }
}
impl<T: XmlElement + XmlEncode> Decoded<'_, T> {
    /// Default output can borrow a validated archive. Configured writers
    /// still check document state and output options in `Writer::replay`.
    fn output_bytes(&self) -> Result<Cow<'_, [u8]>, EncodeError> {
        match self.exact {
            Some(bytes) => Ok(Cow::Borrowed(bytes)),
            None => crate::to_vec(self).map(Cow::Owned),
        }
    }

    /// Write one complete captured document.
    /// # Errors
    /// Propagates model and writer errors.
    pub fn encode(&self, out: &mut Writer<'_>) -> Result<(), EncodeError> {
        self.encode_document(out)
    }
    /// Append to an existing buffer.
    /// # Errors
    /// Propagates document errors.
    pub fn encode_into(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        XmlEncode::encode_into(self, out)
    }
    /// Write to a fixed buffer without changing it on insufficient capacity.
    /// Exact captures copy directly from the original document without allocating.
    /// # Errors
    /// Reports encoding failure or insufficient capacity.
    pub fn encode_slice(&self, out: &mut [u8]) -> Result<usize, EncodeError> {
        XmlEncode::encode_slice(self, out)
    }
    /// Allocate the captured document as bytes.
    /// # Errors
    /// Propagates document encoding failures.
    pub fn to_bytes(&self) -> Result<Vec<u8>, EncodeError> {
        XmlEncode::to_bytes(self)
    }
    /// Allocate the captured document as UTF-8 text.
    /// # Errors
    /// Propagates document encoding failures.
    pub fn to_xml(&self) -> Result<String, EncodeError> {
        XmlEncode::to_xml(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Event, Reader};

    #[test]
    fn only_repeated_nonleaf_siblings_get_a_bounded_hint() {
        let Some(Event::Start(row)) = Reader::new(b"<row>").next_event().unwrap() else {
            panic!()
        };
        let Some(Event::Start(other)) = Reader::new(b"<other>").next_event().unwrap() else {
            panic!()
        };
        for (width, next, capacity) in [
            (4, &row, 4),
            (5, &row, 5),
            (8, &row, 8),
            (9, &row, 4),
            (64, &row, 4),
            (5, &other, 4),
        ] {
            let mut capture = Capture::new(0);
            capture.open(&other, 0, &[]);
            capture.open(&row, 0, &[]);
            for i in 0..width {
                capture.open(&other, i, &[]);
                capture.close(Vec::new(), Fidelity::Preserved, false);
            }
            capture.close(Vec::new(), Fidelity::Preserved, false);
            capture.open(next, 1, &[]);
            assert_eq!(capture.stack[1].children.capacity(), 0);
            capture.open(&other, 0, &[]);
            capture.close(Vec::new(), Fidelity::Preserved, false);
            assert_eq!(capture.stack[1].children.capacity(), capacity);
        }
    }

    #[test]
    fn wide_hints_bound_capacity_and_growth_even_after_a_miss() {
        fn tag(input: &'static [u8]) -> Element<'static> {
            let Some(Event::Start(tag)) = Reader::new(input).next_event().unwrap() else {
                panic!()
            };
            tag
        }
        let row = tag(br#"<row xmlns="urn:r">"#);
        let alias = tag(br#"<a:row xmlns:a="urn:r">"#);
        let other = tag(br#"<row xmlns="urn:other">"#);
        for (first, second, a, b, width, expected, growths) in [
            (&row, &alias, 9, 9, 8, 8, 2),
            (&row, &alias, 9, 9, 9, 10, 3),
            (&row, &alias, 12, 9, 10, 12, 3),
            (&row, &alias, 9, 13, 10, 16, 3),
            (&row, &alias, 9, 10, 11, 16, 4),
            (&row, &alias, 17, 18, 17, 18, 4),
            (&row, &alias, 17, 17, 19, 32, 5),
            (&row, &alias, 24, 17, 17, 24, 4),
            (&row, &alias, 17, 25, 17, 32, 4),
            (&row, &alias, 16, 17, 17, 32, 4),
            (&row, &alias, 17, 5, 17, 20, 3),
            (&other, &alias, 17, 17, 17, 32, 4),
            (&alias, &other, 17, 17, 17, 32, 4),
        ] {
            let mut capture = Capture::new(0);
            capture.open(&other, 0, &[]);
            for (position, (name, count)) in [(first, a), (second, b), (&row, width)]
                .into_iter()
                .enumerate()
            {
                capture.open(name, position, &[]);
                let mut changes = 0;
                let mut capacity = 0;
                for i in 0..count {
                    capture.open(&other, i, &[]);
                    capture.close(Vec::new(), Fidelity::Preserved, false);
                    let next = capture.stack[1].children.capacity();
                    changes += usize::from(next != capacity);
                    capacity = next;
                }
                if position == 2 {
                    assert_eq!((capacity, changes), (expected, growths), "{a}/{b}/{width}");
                }
                capture.close(Vec::new(), Fidelity::Preserved, false);
            }
        }
    }
}
