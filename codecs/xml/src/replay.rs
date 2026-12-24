//! Merge retained source fragments with the model's actual encode operations.
//! The parent selects child names. Only repeated occurrences of the same
//! expanded name consume matches in source order, even if fields are reordered.
use crate::{
    ElementWriter, EncodeError as E, Fidelity, Name, Writer, XmlEncode, capture::Node,
    encode::Contents, writer::escape,
};
use alloc::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, VecDeque},
    string::String,
    vec::Vec,
};

/// Output fragment and its original position when available.
type Part = (usize, Vec<u8>);

/// Remaining serialized bytes for a captured record. Deduct retained and
/// regenerated fragments before copying them, including their XML punctuation.
struct Budget(usize);

impl Budget {
    fn take(&mut self, bytes: usize) -> Result<(), E> {
        if self.0 != usize::MAX {
            self.0 = self.0.checked_sub(bytes).ok_or(E::InsufficientCapacity)?;
        }
        Ok(())
    }

    fn escaped(&mut self, text: &str, attr: bool) -> Result<(), E> {
        if self.0 != usize::MAX {
            self.0 =
                crate::writer::charge_escape(text, self.0, attr).ok_or(E::InsufficientCapacity)?;
        }
        Ok(())
    }

    fn binding(&mut self, prefix: &str, uri: &str) -> Result<(), E> {
        self.take(9 + prefix.len() + usize::from(!prefix.is_empty()))?;
        self.escaped(uri, true)
    }
}

/// One level of buffered output, allowing lexical order to differ from field order.
struct Merge<'a> {
    /// Shared allowance for attributes, body and descendant markup.
    budget: Budget,

    /// Opaque choice payload, mutually exclusive with modeled content.
    raw: Option<(Vec<u8>, Vec<u8>)>,

    /// Inherited formatting for regenerated scalar values and new fields.
    options: &'a crate::Encoder,

    /// Source owner.
    node: &'a Node<'a>,

    /// Source children available to the encoder.
    children: Children<'a>,

    /// New attribute names already emitted.
    added: BTreeSet<(String, String)>,

    /// New scalar declarations on this restored element.
    extra: Vec<(String, String)>,

    /// Last generated namespace prefix number.
    prefix: usize,

    /// Serialized attribute fragments.
    attrs: Vec<Part>,

    /// Serialized child and text fragments.
    body: Vec<Part>,

    /// Source position that would continue the last preserved child run.
    next_position: usize,

    /// Whether retained text has been emitted.
    text: bool,
}

/// Match modeled children by expanded name in source occurrence order.
enum Children<'a> {
    /// One bit per consumed child, indexed by slice order, not source position.
    Small {
        /// Source children, including reserved extensions.
        nodes: &'a [Node<'a>],

        /// Modeled occurrences already emitted.
        used: u8,
    },

    /// Unconsumed suffix of a large list without reserved names.
    Sequential(&'a [Node<'a>]),

    /// Index reserved or out-of-order children to avoid quadratic scans.
    Indexed {
        /// Modeled children grouped by expanded name in occurrence order.
        known: BTreeMap<&'a str, BTreeMap<&'a str, VecDeque<&'a Node<'a>>>>,

        /// Names reserved for retained subtrees.
        unknown: BTreeMap<&'a str, BTreeSet<&'a str>>,
    },
}

impl<'a> Children<'a> {
    fn new(nodes: &'a [Node<'a>]) -> Self {
        if nodes.len() <= u8::BITS as usize {
            return Self::Small { nodes, used: 0 };
        }

        // A reserved name anywhere must take precedence over an earlier match.
        if nodes.iter().all(|child| child.unknown.is_none()) {
            return Self::Sequential(nodes);
        }
        Self::indexed(nodes)
    }

    fn indexed(nodes: &'a [Node<'a>]) -> Self {
        let mut known = BTreeMap::new();
        let mut unknown = BTreeMap::new();
        for child in nodes {
            let name = child.output_name();
            if child.unknown.is_some() {
                unknown
                    .entry(name.namespace)
                    .or_insert_with(BTreeSet::new)
                    .insert(name.local);
            } else {
                known
                    .entry(name.namespace)
                    .or_insert_with(BTreeMap::new)
                    .entry(name.local)
                    .or_insert_with(VecDeque::new)
                    .push_back(child);
            }
        }
        Self::Indexed { known, unknown }
    }

    fn take(&mut self, name: Name<'_>) -> Result<Option<&'a Node<'a>>, E> {
        match self {
            Self::Small { nodes, used } => {
                // A reserved name anywhere in the list takes precedence.
                if nodes
                    .iter()
                    .any(|n| n.unknown.is_some() && n.tag.name() == name)
                {
                    return Err(E::UnmatchedOwner);
                }
                for (i, child) in nodes.iter().enumerate() {
                    let bit = 1 << i;
                    if *used & bit == 0 && child.output_name() == name {
                        *used |= bit;
                        return Ok(Some(child));
                    }
                }
                Ok(None)
            }
            Self::Sequential(rest) => {
                let Some((next, tail)) = rest.split_first() else {
                    return Ok(None);
                };
                if next.output_name() == name {
                    *rest = tail;
                    return Ok(Some(next));
                }

                // Index only once. Consumed occurrences must never match again.
                *self = Self::indexed(rest);
                self.take(name)
            }
            Self::Indexed { known, unknown } => {
                if unknown
                    .get(name.namespace)
                    .is_some_and(|names| names.contains(name.local))
                {
                    return Err(E::UnmatchedOwner);
                }
                Ok(known
                    .get_mut(name.namespace)
                    .and_then(|m| m.get_mut(name.local))
                    .and_then(VecDeque::pop_front))
            }
        }
    }

    fn has_unmatched_owner(&self) -> bool {
        match self {
            Self::Small { nodes, used } => nodes
                .iter()
                .enumerate()
                .any(|(i, n)| n.retained && n.unknown.is_none() && *used & (1 << i) == 0),
            Self::Sequential(rest) => rest.iter().any(|node| node.retained),
            Self::Indexed { known, .. } => known
                .values()
                .flat_map(BTreeMap::values)
                .flatten()
                .any(|n| n.retained),
        }
    }
}

fn ordered<'a>(
    mut out: Vec<u8>,
    prefix: &[u8],
    mut parts: Vec<Part>,
    extensions: impl Iterator<Item = (usize, &'a [u8])>,
    preserved: bool,
) -> Vec<u8> {
    let mut extensions = extensions.peekable();
    if out.is_empty() && parts.len() == 1 && extensions.peek().is_none() {
        return parts.pop().unwrap().1;
    }
    if preserved {
        parts.sort_by_key(|p| p.0);
    }
    out.reserve(parts.iter().map(|p| p.1.len()).sum());
    let mut parts = parts.into_iter().peekable();
    let mut count = 0;
    for (position, raw) in extensions {
        while parts.peek().is_some_and(|p| {
            if preserved {
                p.0 < position
            } else {
                count < position
            }
        }) {
            out.extend(parts.next().unwrap().1);
            count += 1;
        }
        out.extend_from_slice(prefix);
        out.extend_from_slice(raw);
        count += 1;
    }
    for (_, part) in parts {
        out.extend(part);
    }
    out
}

pub(crate) fn contents(
    node: &Node<'_>,
    value: &dyn XmlEncode,
    out: &mut ElementWriter<'_>,
) -> Result<(), E> {
    if out.name() != node.tag.name() {
        return Err(E::UnmatchedOwner);
    }
    let (attrs, body) = fragments(
        node,
        value,
        out.writer.options(),
        out.writer.replay_budget(),
    )?;
    out.writer.restore(node.tag.qualified, &attrs, &body)
}

/// Reuse the captured name and namespace declarations. Only new subtrees
/// need a writer to select prefixes and validate freshly supplied names.
fn fragments<'a>(
    node: &Node<'a>,
    value: &dyn XmlEncode,
    options: &crate::Encoder,
    limit: usize,
) -> Result<(Vec<u8>, Cow<'a, [u8]>), E> {
    if node.detached {
        return Err(E::UnmatchedOwner);
    }
    let mut budget = Budget(limit);
    if limit != usize::MAX {
        for (_, attr, known) in &node.attributes {
            if !known {
                budget.take(1 + attr.raw.len())?;
            }
        }
        for child in &node.children {
            if let Some(raw) = child.unknown {
                budget.take(raw.len())?;
            }
        }
    }
    let mut merge = Merge::new(node, options);
    merge.budget = budget;
    value.xml_encode(&mut ElementWriter {
        name: node.tag.name(),
        writer: &mut merge,
    })?;
    if merge.children.has_unmatched_owner() {
        return Err(E::UnmatchedOwner);
    }
    if let Some((attrs, body)) = merge.raw {
        if node.retained || merge.text || !merge.attrs.is_empty() || !merge.body.is_empty() {
            return Err(E::UnmatchedOwner);
        }
        return Ok((attrs, Cow::Owned(body)));
    }
    let mut attrs = Vec::new();
    if node.declares {
        for (p, uri) in &node.context.as_ref().unwrap().local {
            merge.budget.binding(p, uri)?;
            binding(&mut attrs, p, uri);
        }
    }
    for (p, uri) in &merge.extra {
        merge.budget.binding(p, uri)?;
        binding(&mut attrs, p, uri);
    }
    let preserved = node.fidelity == Fidelity::Preserved;
    let attrs = ordered(
        attrs,
        b" ",
        merge.attrs,
        node.attributes
            .iter()
            .filter(|a| !a.2)
            .map(|(i, a, _)| (*i, a.raw.as_bytes())),
        preserved,
    );
    if merge.text
        && merge.body.is_empty()
        && let Some(raw) = node.text
    {
        return Ok((attrs, Cow::Borrowed(raw.as_bytes())));
    }
    let body = ordered(
        Vec::new(),
        b"",
        merge.body,
        node.children
            .iter()
            .filter_map(|c| Some((c.position, c.unknown?.as_bytes()))),
        preserved,
    );
    Ok((attrs, Cow::Owned(body)))
}

pub(crate) fn binding(attrs: &mut Vec<u8>, p: &str, uri: &str) {
    attrs.extend_from_slice(b" xmlns");
    if !p.is_empty() {
        attrs.push(b':');
        attrs.extend_from_slice(p.as_bytes());
    }
    assignment(attrs, uri);
}

fn assignment(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(b"=\"");
    escape(out, text, true);
    out.push(b'"');
}

impl<'a> Merge<'a> {
    fn new(node: &'a Node<'a>, options: &'a crate::Encoder) -> Self {
        Self {
            options,
            budget: Budget(usize::MAX),
            raw: None,
            node,
            children: Children::new(&node.children),
            added: BTreeSet::new(),
            prefix: 0,
            extra: Vec::new(),
            attrs: Vec::new(),
            body: Vec::new(),
            next_position: usize::MAX,
            text: false,
        }
    }

    /// Preserved ordering uses source positions, so consecutive children
    /// can share a fragment keyed by the first position. Semantic ordering
    /// counts individual fragments when inserting extensions.
    fn child_buffer(&mut self, position: usize) -> &mut Vec<u8> {
        let adjacent = self.node.fidelity == Fidelity::Preserved
            && self.next_position == position
            && self.body.last().is_some_and(|part| part.0 != usize::MAX);
        if !adjacent {
            self.body.push((position, Vec::new()));
        }
        self.next_position = position + 1;
        &mut self.body.last_mut().unwrap().1
    }

    /// Keep a lone retained scalar in the input until another fragment needs ordering.
    fn defer_text(&mut self) -> bool {
        if self.node.text.is_some() && self.node.children.is_empty() && self.body.is_empty() {
            self.text = true;
            return true;
        }
        false
    }

    fn fresh_prefix(&mut self) -> String {
        'candidate: loop {
            self.prefix += 1;
            let prefix = alloc::format!("a{}", self.prefix);
            if self.options.prefixes.iter().any(|p| p.name == prefix) {
                continue;
            }
            let mut scope = self.node.context.as_deref();
            while let Some(current) = scope {
                if current.local.iter().any(|(p, _)| *p == prefix) {
                    continue 'candidate;
                }
                scope = current.parent.as_deref();
            }
            return prefix;
        }
    }
    fn merge_attribute(&mut self, n: Name<'_>, text: &str, preserve: bool) -> Result<(), E> {
        if self.text || !self.body.is_empty() || !text.chars().all(crate::character) {
            return Err(E::InvalidValue);
        }
        let mut bytes = alloc::vec![b' '];
        let position = if let Some((i, a, known)) =
            self.node.attributes.iter().find(|a| a.1.tag.name() == n)
        {
            if !known || self.attrs.iter().any(|p| p.0 == *i) {
                return Err(E::InvalidValue);
            }
            if preserve {
                self.budget.take(1 + a.raw.len())?;
                bytes.extend_from_slice(a.raw.as_bytes());
            } else {
                self.budget.take(4 + a.tag.qualified.len())?;
                self.budget.escaped(text, true)?;
                bytes.extend_from_slice(a.tag.qualified.as_bytes());
                assignment(&mut bytes, text);
            }
            *i
        } else {
            if !crate::ncname(n.local)
                || (n.local == "xmlns" && n.namespace.is_empty())
                || n.namespace == crate::XMLNS
                || !n.namespace.chars().all(crate::character)
                || !self.added.insert((n.namespace.into(), n.local.into()))
            {
                return Err(E::InvalidValue);
            }
            self.budget.take(4 + n.local.len())?;
            self.budget.escaped(text, true)?;
            match n.namespace {
                "" => (),
                crate::XML => {
                    self.budget.take(4)?;
                    bytes.extend_from_slice(b"xml:");
                }
                uri => {
                    let prefix = self.fresh_prefix();
                    self.budget.binding(&prefix, uri)?;
                    self.budget.take(prefix.len() + 1)?;
                    bytes.clear();
                    binding(&mut bytes, &prefix, uri);
                    bytes.push(b' ');
                    bytes.extend_from_slice(prefix.as_bytes());
                    bytes.push(b':');
                }
            }
            bytes.extend_from_slice(n.local.as_bytes());
            assignment(&mut bytes, text);
            usize::MAX
        };
        self.attrs.push((position, bytes));
        Ok(())
    }
}

impl Contents for Merge<'_> {
    fn replay_budget(&self) -> usize {
        self.budget.0
    }
    fn cdata(&self, text: &str) -> Result<String, E> {
        if self.node.text.is_some() {
            if !text.chars().all(crate::character) {
                return Err(E::InvalidValue);
            }
            return Ok(String::new());
        }
        crate::lexical::cdata(text, self.budget.0)
    }
    fn namespaces(&self) -> crate::qname::Plan {
        let mut plan = crate::qname::Plan::default();
        plan.open = !self.text && self.body.is_empty();
        let mut context = self.node.context.as_deref();
        while let Some(scope) = context {
            for (p, uri) in &scope.local {
                plan.active
                    .entry((*p).into())
                    .or_insert_with(|| uri.as_ref().into());
            }
            context = scope.parent.as_deref();
        }
        plan.active.extend(self.extra.iter().cloned());
        plan
    }
    fn declare(&mut self, bindings: crate::qname::Declarations) -> Result<(), E> {
        self.extra.extend(bindings);
        Ok(())
    }

    fn options(&self) -> &crate::Encoder {
        self.options
    }
    fn lexical(&mut self, text: &str) -> Result<(), E> {
        if (self.text && self.node.text.is_some()) || self.defer_text() {
            return Ok(());
        }
        let raw = self.node.text.unwrap_or(text);
        self.budget.take(raw.len())?;
        if let Some((usize::MAX, bytes)) = self.body.last_mut() {
            crate::writer::append_lexical(bytes, raw);
        } else {
            self.body.push((usize::MAX, raw.as_bytes().to_vec()));
        }
        self.text = true;
        Ok(())
    }
    fn restore(&mut self, tag: &str, attrs: &[u8], body: &[u8]) -> Result<(), E> {
        if tag != self.node.tag.qualified || self.raw.is_some() {
            return Err(E::UnmatchedOwner);
        }
        self.budget.take(attrs.len())?;
        self.budget.take(body.len())?;
        self.raw = Some((attrs.to_vec(), body.to_vec()));
        Ok(())
    }
    fn attr(&mut self, n: Name<'_>, text: &str) -> Result<(), E> {
        self.merge_attribute(n, text, self.node.fidelity == Fidelity::Preserved)
    }
    fn selector(&mut self, label: Name<'_>) -> Result<(), E> {
        let attr = Name::new(crate::XSI, "type");

        // The original scope is restored with this node. Only reuse the
        // assignment if the write-side mapping selects the same expanded name.
        if self.node.fidelity == Fidelity::Preserved
            && let Some((_, a, true)) = self.node.attributes.iter().find(|a| a.1.tag.name() == attr)
        {
            let (prefix, local) = crate::reader::parts(a.value.trim_matches(crate::space))
                .map_err(|_| E::InvalidValue)?;
            let uri = crate::capture::namespace(&self.node.context, prefix)
                .or_else(|| prefix.is_empty().then_some(""));
            if local == label.local && uri == Some(label.namespace) {
                return self.merge_attribute(attr, "", true);
            }
        }
        let mut plan = self.namespaces();
        let mut text = plan.choose(self.options, label.namespace)?;
        if !text.is_empty() {
            text.push(':');
        }
        text.push_str(label.local);
        self.merge_attribute(attr, &text, false)?;
        self.declare(plan.pending)?;
        Ok(())
    }
    fn text(&mut self, text: &str) -> Result<(), E> {
        if !text.chars().all(crate::character) {
            return Err(E::InvalidValue);
        }
        if self.defer_text() {
            return Ok(());
        }
        let mut bytes = Vec::new();
        if let Some(raw) = self.node.text {
            if self.text {
                return Ok(());
            }
            self.budget.take(raw.len())?;
            bytes.extend_from_slice(raw.as_bytes());
        } else {
            self.budget.escaped(text, false)?;
            escape(&mut bytes, text, false);
        }
        self.text = true;
        if let Some((usize::MAX, prev)) = self.body.last_mut() {
            crate::writer::append_lexical(
                prev,
                core::str::from_utf8(&bytes).map_err(|_| E::InvalidValue)?,
            );
        } else {
            self.body.push((usize::MAX, bytes));
        }
        Ok(())
    }
    fn child(&mut self, n: Name<'_>, value: &dyn XmlEncode) -> Result<(), E> {
        let child = self.children.take(n)?;
        if let Some(child) = child
            && !child.detached
        {
            let (attrs, body) = fragments(child, value, self.options, self.budget.0)?;
            let tag = child.tag.qualified.as_bytes();
            let empty = body.is_empty() && !self.options.expand;
            let len =
                tag.len() + attrs.len() + 3 + if empty { 0 } else { body.len() + tag.len() + 2 };
            self.budget.take(len)?;
            let bytes = self.child_buffer(child.position);
            bytes.reserve(len);
            bytes.push(b'<');
            bytes.extend_from_slice(tag);
            bytes.extend_from_slice(&attrs);
            if empty {
                bytes.extend_from_slice(b"/>");
            } else {
                bytes.push(b'>');
                bytes.extend_from_slice(&body);
                bytes.extend_from_slice(b"</");
                bytes.extend_from_slice(tag);
                bytes.push(b'>');
            }
            return Ok(());
        }

        let position = match child {
            Some(child) if child.retained => return Err(E::UnmatchedOwner),
            Some(child) => child.position,
            None => usize::MAX,
        };
        let mut bytes = Vec::new();

        // Restored ancestors may shadow document bindings. Make each
        // new fragment self-contained using the preferred spellings.
        let mut options = self.options.clone().declaration(false);
        for prefix in &mut options.prefixes {
            prefix.root = false;
        }
        let mut writer = Writer::configured(&mut bytes, Cow::Owned(options));
        self.budget.take(b" xmlns=\"\"".len())?;
        writer.limit = self.budget.0;
        if writer.limit == usize::MAX {
            writer.element(n, value)?;
        } else {
            writer.bounded_element(n, value)?;
        }
        writer.finish()?;
        self.budget.take(bytes.len())?;

        // Newly emitted subtrees must not inherit an input default namespace.
        let end = bytes
            .iter()
            .position(|b| matches!(b, b' ' | b'/' | b'>'))
            .ok_or(E::InvalidValue)?;
        bytes.splice(end..end, b" xmlns=\"\"".iter().copied());

        // A custom encoder may add a child after emitting a captured scalar.
        if self.text
            && self.body.is_empty()
            && let Some(raw) = self.node.text
        {
            self.budget.take(raw.len())?;
            self.body.push((usize::MAX, raw.as_bytes().to_vec()));
        }
        self.next_position = usize::MAX;
        self.body.push((position, bytes));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Encoder, Event, Reader, capture::Capture};

    fn scalar(raw: &'static str) -> Node<'static> {
        let Some(Event::Start(element)) = Reader::new(b"<x>").next_event().unwrap() else {
            panic!()
        };
        let mut capture = Capture::new(0);
        capture.open(&element, 0, &[]);
        let mut node = capture.stack.pop().unwrap();
        node.fidelity = Fidelity::Preserved;
        node.text = Some(raw);
        node
    }

    #[test]
    fn sequential_matches_keep_the_index_unallocated_until_a_miss() {
        let mut nodes: Vec<_> = (0..12).map(|_| scalar("1")).collect();
        nodes[11].retained = true;
        assert!(matches!(Children::new(&nodes[..8]), Children::Small { .. }));
        for prefix in [0, 1, 8, 11, 12] {
            let mut children = Children::new(&nodes);
            for node in &nodes[..prefix] {
                let matched = children.take("x".into()).unwrap().unwrap();
                assert!(core::ptr::eq(matched, node));
            }
            assert!(matches!(children, Children::Sequential(rest) if rest.len() == 12 - prefix));
            assert_eq!(children.has_unmatched_owner(), prefix < 12);
            assert!(children.take("generated".into()).unwrap().is_none());
            assert_eq!(matches!(children, Children::Indexed { .. }), prefix < 12);
            assert_eq!(children.has_unmatched_owner(), prefix < 12);
            for node in &nodes[prefix..] {
                let matched = children.take("x".into()).unwrap().unwrap();
                assert!(core::ptr::eq(matched, node));
            }
            assert!(!children.has_unmatched_owner());
            assert!(children.take("x".into()).unwrap().is_none());
        }
    }

    #[test]
    fn trailing_reserved_name_preempts_an_earlier_modeled_match() {
        let mut nodes: Vec<_> = (0..9).map(|_| scalar("1")).collect();
        nodes[8].unknown = Some("<x/>");
        let mut children = Children::new(&nodes);
        assert!(matches!(children, Children::Indexed { .. }));
        assert!(matches!(children.take("x".into()), Err(E::UnmatchedOwner)));
    }

    #[test]
    fn only_adjacent_preserved_children_share_a_fragment() {
        let options = Encoder::new();
        for (fidelity, expected) in [(Fidelity::Preserved, 3), (Fidelity::Semantic, 6)] {
            let mut parent = scalar("");
            parent.text = None;
            parent.fidelity = fidelity;
            for position in [0, 1, 3, 4, 5, 7] {
                let mut child = scalar("01");
                child.position = position;
                parent.children.push(child);
            }
            let mut merge = Merge::new(&parent, &options);
            for _ in 0..6 {
                merge.child("x".into(), &1u32).unwrap();
            }
            assert_eq!(merge.body.len(), expected);
            if fidelity == Fidelity::Preserved {
                assert_eq!(merge.body[1].0, 3);
                assert_eq!(merge.body[1].1, b"<x>01</x>".repeat(3));
            }
        }
    }

    #[test]
    fn retained_scalar_borrows_the_original_bytes() {
        for raw in ["", "0&#49;", "<![CDATA[1]]><!--tail-->"] {
            let node = scalar(raw);
            let (_, body) = fragments(&node, &1u32, &Encoder::new(), usize::MAX).unwrap();
            assert!(matches!(body, Cow::Borrowed(_)));
            assert_eq!(body.as_ptr(), raw.as_ptr());
            assert_eq!(&*body, raw.as_bytes());
        }
    }

    #[test]
    fn deferred_lexical_text_keeps_writer_order_and_validation() {
        struct Custom;
        impl XmlEncode for Custom {
            fn xml_encode(&self, out: &mut ElementWriter<'_>) -> Result<(), E> {
                out.cdata("first")?;
                out.text("second")?;
                assert_eq!(out.attribute("late", &1u8), Err(E::InvalidValue));
                assert_eq!(out.text("\0"), Err(E::InvalidValue));
                out.value("extra", &2u8)
            }
        }
        let (_, body) = fragments(&scalar("&#49;"), &Custom, &Encoder::new(), usize::MAX).unwrap();
        assert_eq!(&*body, br#"&#49;<extra xmlns="">2</extra>"#);
    }
}
