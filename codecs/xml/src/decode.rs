use crate::{
    Config, Decoded, Decoder, ExtensionKind, ExtensionPolicy as P, Fidelity, capture::Capture,
    policy::Policy,
};
use crate::{
    DecodeError as E, Element, Event, Match, Name, Reader, XmlDecodeValue, XmlElement, space,
};
use alloc::{borrow::Cow, vec::Vec};
use core::cell::{Cell, RefCell};

/// Decode contents from one bounded element scope.
pub trait XmlDecode<'de>: Sized {
    /// Consume the current element's contents. The caller checks its boundary.
    /// # Errors
    /// Return a decoding error for invalid fields.
    fn xml_decode(element: &mut ElementReader<'de, '_>) -> Result<Self, E>;

    /// Bind a decoder to this type.
    fn decoder() -> crate::DecoderBuilder<Self> {
        crate::DecoderBuilder::new()
    }

    /// Capture one complete document with its requested metadata.
    /// # Errors
    /// Reports malformed XML and mapping errors.
    fn capture_exact(bytes: &'de [u8]) -> Result<Decoded<'de, Self>, E>
    where
        Self: XmlElement,
    {
        Decoder::default().capture_exact(bytes)
    }

    /// Decode a string, honoring custom [`Self::decode_exact`] implementations
    /// by default. Generated codecs use [`Reader::from_text`] directly.
    /// # Errors
    /// Rejects malformed XML and mapping errors.
    fn decode_str(text: &'de str) -> Result<Self, E>
    where
        Self: XmlElement,
    {
        Self::decode_exact(text.as_bytes())
    }

    /// Decode a complete UTF-8 document with default limits.
    /// # Errors
    /// Rejects mismatched roots, malformed contents and trailing markup.
    fn decode_exact(bytes: &'de [u8]) -> Result<Self, E>
    where
        Self: XmlElement,
    {
        Reader::new(bytes).decode_exact()
    }
}

/// Decode a complete UTF-8 document with default limits.
/// # Errors
/// Propagates XML and typed decoding errors.
pub fn from_slice<'de, T: XmlElement + XmlDecode<'de>>(bytes: &'de [u8]) -> Result<T, E> {
    T::decode_exact(bytes)
}

/// Decode a complete XML string.
/// # Errors
/// Propagates XML and typed decoding errors.
pub fn from_str<'de, T: XmlElement + XmlDecode<'de>>(text: &'de str) -> Result<T, E> {
    T::decode_str(text)
}

impl<'de> Reader<'de> {
    /// Consume a fresh reader, using its configured limits.
    /// # Errors
    /// Requires exactly one matching root and a valid document suffix.
    pub fn decode_exact<T: XmlDecode<'de> + XmlElement>(self) -> Result<T, E> {
        self.visit_root(decode_named::<T>)
    }

    /// Read one complete document using caller state to interpret its root.
    ///
    /// The visitor chooses which expanded names to accept. Use
    /// [`ElementReader::decode`] to dispatch by a model's own identity.
    /// The result can borrow the input. Keep the visitor free of side effects
    /// because closing markup or the document suffix can still invalidate it.
    ///
    /// ```
    /// use xml::{DecodeError, Reader};
    ///
    /// let expected_id = "42";
    /// let reply = br#"<Reply id="42"><Status>OK</Status></Reply>"#;
    /// let status: &str = Reader::new(reply).visit_root(|root| {
    ///     if root.name() != "Reply".into() || root.attribute::<&str>("id")? != expected_id {
    ///         return Err(DecodeError::Unexpected);
    ///     }
    ///     root.value("Status")
    /// })?;
    /// assert_eq!(status, "OK");
    /// # Ok::<(), DecodeError>(())
    /// ```
    ///
    /// # Errors
    /// Requires a fresh reader and a single root. Propagates visitor errors,
    /// unconsumed content, malformed XML and limit violations.
    pub fn visit_root<T>(
        mut self,
        visit: impl FnOnce(&mut ElementReader<'de, '_>) -> Result<T, E>,
    ) -> Result<T, E> {
        self.visit_document(Policy::default(), None, None, visit)
    }

    pub(crate) fn document<T: XmlDecode<'de> + XmlElement>(
        &mut self,
        overrides: Policy,
        capture: Option<&mut Capture<'de>>,
        trace: Option<&mut Trace>,
    ) -> Result<T, E> {
        self.visit_document(overrides, capture, trace, decode_named::<T>)
    }

    fn visit_document<T>(
        &mut self,
        overrides: Policy,
        capture: Option<&mut Capture<'de>>,
        trace: Option<&mut Trace>,
        visit: impl FnOnce(&mut ElementReader<'de, '_>) -> Result<T, E>,
    ) -> Result<T, E> {
        if !self.at_start() {
            return Err(E::Unexpected);
        }
        let input = self.remaining();
        let root = loop {
            if let Event::Start(element) = self.next_event()?.ok_or(E::Missing)? {
                break element;
            }
        };
        let result = scope(
            self,
            root,
            Context {
                input,
                overrides,
                capture,
                trace,
                policy: overrides,
                claimed: None,
            },
            0,
            visit,
        )?;

        // The low-level reader validates the prolog and everything after the root.
        while self.next_event()?.is_some() {}
        Ok(result)
    }
}

/// Document state shared by nested element scopes.
struct Context<'de, 'r> {
    /// Optional diagnostic stack populated only on errors.
    trace: Option<&'r mut Trace>,

    /// Original input for source offsets.
    input: &'de str,

    /// Explicit document-wide settings.
    overrides: Policy,

    /// Optional metadata collector.
    capture: Option<&'r mut Capture<'de>>,

    /// Resolved settings for this scope.
    policy: Policy,

    /// Attributes already handled by an enclosing protocol.
    claimed: Option<fn(Name<'_>) -> bool>,
}

/// Classification at the original assignment position. An explicit skip wins.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Assignment {
    /// Unmodeled attribute subject to extension policy.
    #[default]
    Unknown,

    /// Consumed by a field or selector.
    Known,

    /// Omitted even when preserving extensions.
    Excluded,
}

/// Most start tags fit inline. Wide tags grow only to the highest claimed position.
#[derive(Default)]
struct Assignments {
    /// Common positions on the owning element.
    inline: [Assignment; 16],

    /// Further positions when needed.
    rest: Vec<Assignment>,
}
impl Assignments {
    fn set(&mut self, index: usize, value: Assignment) {
        let slot = if index < self.inline.len() {
            &mut self.inline[index]
        } else {
            let i = index - self.inline.len();
            if i >= self.rest.len() {
                self.rest.resize(i + 1, Assignment::Unknown);
            }
            &mut self.rest[i]
        };
        if *slot != Assignment::Excluded {
            *slot = value;
        }
    }
    fn get(&self, index: usize) -> Assignment {
        if index < self.inline.len() {
            self.inline[index]
        } else {
            self.rest
                .get(index - self.inline.len())
                .copied()
                .unwrap_or_default()
        }
    }
}

/// A cursor restricted to one element. Input borrows can outlive the cursor.
pub struct ElementReader<'de, 'r> {
    /// Current policy and capture state.
    context: Context<'de, 'r>,

    /// Input remaining just after the opening tag.
    initial: usize,

    /// Reserved discriminator assignment.
    discriminator: Option<usize>,

    /// Scalar fields can raise retention without changing sibling policies.
    scalar_fidelity: Cell<Fidelity>,

    /// Attribute positions for strict decoding and capture.
    assignments: RefCell<Assignments>,

    /// Number of child elements visited.
    children: usize,

    /// Position among sibling elements.
    position: usize,

    /// The caller classified this subtree as unknown.
    unmatched: bool,

    /// Selected start tag and normalized attributes.
    start: Element<'de>,

    /// Shared parser for this subtree.
    reader: &'r mut Reader<'de>,

    /// The end event was consumed.
    ended: bool,

    /// A failed read cannot be retried as a different mapping.
    failure: Option<E>,
}

fn scope<'de, T>(
    reader: &mut Reader<'de>,
    start: Element<'de>,
    mut context: Context<'de, '_>,
    position: usize,
    read: impl FnOnce(&mut ElementReader<'de, '_>) -> Result<T, E>,
) -> Result<T, E> {
    if let Some(c) = context.capture.as_mut() {
        c.open(&start, position, reader.local());
    }
    let held = reader.hold_scope();
    let mut element = ElementReader {
        context,
        initial: reader.remaining().len(),
        discriminator: None,
        scalar_fidelity: Cell::default(),
        assignments: RefCell::default(),
        children: 0,
        position,
        unmatched: false,
        start,
        reader,
        ended: false,
        failure: None,
    };
    let result = read(&mut element).and_then(|value| {
        // A scalar can consume its end tag before reporting a value error.
        if let Some(error) = element.failure {
            return Err(error);
        }
        if !element.ended && element.next_start()?.is_some() {
            return Err(E::Unexpected);
        }
        let policy = element.context.policy;
        if element.context.capture.is_some()
            || policy.retains()
            || (policy.attributes == Some(P::Deny) && !element.start.attributes.is_empty())
        {
            element.finish()?;
        }
        Ok(value)
    });
    if let Some(held) = held {
        element.reader.release_scope(held);
    }
    if result.is_err() {
        let offset = element.offset(element.start.tag.qualified) - 1;
        if let Some(trace) = element.context.trace {
            if trace.names.is_empty() {
                trace.offset = offset;
            }
            trace.names.push(element.start.name().local.into());
        }
    }
    result
}

impl<'de> ElementReader<'de, '_> {
    /// Apply local defaults before reading fields. Explicit decoder settings win.
    /// # Errors
    /// A plain decode cannot satisfy a retention request.
    pub fn configure(&mut self, config: Config) -> Result<(), E> {
        let p = self
            .context
            .policy
            .overlay(config.policy)
            .overlay(self.context.overrides);
        self.context.policy = p;
        if p.retains() && self.context.capture.is_none() {
            self.failure = Some(E::PolicyConflict);
            return Err(E::PolicyConflict);
        }
        Ok(())
    }

    // Flattened records have no independent start tag. Combine requirements
    // without letting field declaration order decide which policy wins.
    #[doc(hidden)]
    pub fn flatten_policy(&mut self, mut config: Config) -> Result<(), E> {
        let p = self.context.policy;
        config.policy.attributes = p.attributes.max(config.policy.attributes);
        config.policy.elements = p.elements.max(config.policy.elements);
        config.policy.fidelity = p.fidelity.max(config.policy.fidelity);
        self.configure(config)
    }

    fn offset(&self, part: &str) -> usize {
        part.as_ptr() as usize - self.context.input.as_ptr() as usize
    }

    fn finish(&mut self) -> Result<(), E> {
        let policy = self.context.policy;
        if policy.retains() && self.context.capture.is_none() {
            return Err(E::PolicyConflict);
        }
        let mut attrs = Vec::new();
        if !self.unmatched && (self.context.capture.is_some() || policy.attributes == Some(P::Deny))
        {
            let single = self.start.attributes.len() == 1;
            for (position, a) in core::mem::take(&mut self.start.attributes)
                .into_iter()
                .enumerate()
            {
                let known = match self.assignments.get_mut().get(position) {
                    Assignment::Excluded => continue,
                    Assignment::Known => true,
                    Assignment::Unknown
                        if self.context.claimed.is_some_and(|f| f(a.tag.name())) =>
                    {
                        continue;
                    }
                    Assignment::Unknown => false,
                };
                if !known {
                    match policy.attributes.unwrap_or_default() {
                        P::Ignore => continue,
                        P::Deny => {
                            return Err(E::Unknown {
                                attribute: true,
                                offset: self.offset(a.raw),
                                length: a.tag.qualified.len(),
                            });
                        }
                        P::Preserve => {
                            let offset = self.offset(a.raw);
                            if let Some(c) = self.context.capture.as_mut() {
                                c.record(
                                    a.tag.clone(),
                                    position,
                                    a.raw,
                                    ExtensionKind::Attribute,
                                    offset,
                                )?;
                            }
                        }
                    }
                }
                if self.context.capture.is_some() {
                    // A single retained attribute otherwise reserves four slots.
                    if single {
                        attrs.reserve_exact(1);
                    }
                    attrs.push((position, a, known));
                }
            }
        }
        if let Some(c) = self.context.capture.as_mut() {
            c.close(
                attrs,
                policy
                    .fidelity
                    .unwrap_or_default()
                    .max(self.scalar_fidelity.get()),
                self.unmatched && policy.elements != Some(P::Preserve),
            );
        }
        Ok(())
    }

    #[doc(hidden)]
    pub fn exclude_attribute(&self, name: Name<'_>) {
        if let Some(index) = self
            .start
            .attributes
            .iter()
            .position(|a| a.tag.matches(name))
        {
            self.assignments
                .borrow_mut()
                .set(index, Assignment::Excluded);
        }
    }

    /// Decode this field normally but never bind its source to a different field.
    #[doc(hidden)]
    pub fn detach_input(&mut self) {
        if let Some(node) = self
            .context
            .capture
            .as_mut()
            .and_then(|c| c.stack.last_mut())
        {
            node.detached = true;
        }
    }

    /// Keep a renamed child's ordering slot unless an enclosing field omits it.
    #[doc(hidden)]
    pub fn replace_input(&mut self, name: Name<'static>) {
        if let Some(capture) = self.context.capture.as_mut() {
            let child = capture.stack.len() > 1;
            if let Some(node) = capture.stack.last_mut()
                && !node.detached
            {
                node.detached = true;
                if child {
                    node.replacement = Some(alloc::boxed::Box::new(name));
                }
            }
        }
    }

    #[doc(hidden)]
    pub fn exclude_child(&mut self) -> Result<(), E> {
        self.unmatched = true;
        self.context.policy.elements = Some(P::Ignore);
        self.skip()
    }

    #[doc(hidden)]
    pub fn scalar_policy<T: XmlDecodeValue<'de>>(&self) -> Result<(), E> {
        let p = T::value_config().policy.overlay(self.context.overrides);
        if p.fidelity.unwrap_or_default() != Fidelity::Semantic && self.context.capture.is_none() {
            return Err(E::PolicyConflict);
        }
        self.scalar_fidelity.set(
            self.scalar_fidelity
                .get()
                .max(p.fidelity.unwrap_or_default()),
        );
        Ok(())
    }

    /// Apply the enclosing owner's policy to this unclaimed child.
    /// # Errors
    /// Reports denied names, invalid subtrees and exhausted limits.
    pub fn unknown(&mut self) -> Result<(), E> {
        if self
            .context
            .capture
            .as_ref()
            .is_some_and(|c| c.stack.len() < 2)
            || self.unmatched
            || self.ended
        {
            return Err(E::Unexpected);
        }
        let start = self.offset(self.start.tag.qualified) - 1;
        let policy = self.context.policy.elements.unwrap_or_default();
        if policy == P::Deny {
            let error = E::Unknown {
                attribute: false,
                offset: start,
                length: self.start.tag.qualified.len(),
            };
            self.failure = Some(error);
            return Err(error);
        }
        self.unmatched = true;
        self.skip()?;
        if policy == P::Preserve {
            let raw = &self.context.input
                [start..self.context.input.len() - self.reader.remaining().len()];
            let c = self.context.capture.as_mut().ok_or(E::PolicyConflict)?;
            c.record(
                self.start.tag.clone(),
                self.position,
                raw,
                ExtensionKind::Element,
                start,
            )
            .inspect_err(|&err| self.failure = Some(err))?;
            c.stack.last_mut().ok_or(E::Unexpected)?.unknown = Some(raw);
        }
        Ok(())
    }

    /// Name selected by the enclosing codec.
    #[must_use]
    pub fn name(&self) -> Name<'_> {
        self.start.name()
    }

    /// Borrow the namespace context of this element, including after text consumption.
    #[must_use]
    pub fn value_scope(&self) -> crate::ValueScope<'_> {
        self.reader.value_scope()
    }

    /// Claim otherwise unmatched attributes for the current element and its descendants.
    ///
    /// Use this when an enclosing protocol handles its own attributes before
    /// delegating to a model. Matching expanded names are exempt from unknown
    /// attribute rejection and preservation. Explicit model fields still read
    /// them normally. This never skips XML validation or resource limits.
    ///
    /// A child may replace the predicate for its own subtree. Returning to the
    /// parent restores the parent's predicate.
    pub fn claim_attributes(&mut self, handled: fn(Name<'_>) -> bool) {
        self.context.claimed = Some(handled);
    }

    /// Inspect attributes in document order. Use `attribute` to claim a value
    /// for the model before the owner applies its unknown-attribute policy.
    #[must_use]
    pub fn attributes(&self) -> &[crate::Attribute<'de>] {
        &self.start.attributes
    }

    /// Read a required scalar attribute. Unqualified names ignore the default namespace.
    /// # Errors
    /// Rejects absent attributes and invalid scalar values.
    pub fn attribute<'n, T: XmlDecodeValue<'de>>(&self, name: impl Into<Name<'n>>) -> Result<T, E> {
        let index = self.claim_attribute::<T>(name.into())?;
        let value = T::decode_value_in(
            self.start.attributes[index].value.clone(),
            self.value_scope(),
        )?;
        if self.context.capture.is_some() && value.replay_label().is_ok_and(|label| label.is_some())
        {
            self.assignments
                .borrow_mut()
                .set(index, Assignment::Excluded);
        }
        Ok(value)
    }

    fn claim_attribute<T: XmlDecodeValue<'de>>(&self, name: Name<'_>) -> Result<usize, E> {
        let index = self
            .start
            .attributes
            .iter()
            .position(|a| a.tag.matches(name))
            .ok_or(E::Missing)?;
        if self.discriminator == Some(index) {
            return Err(E::Ambiguous);
        }
        if self.context.capture.is_some() || self.context.policy.attributes == Some(P::Deny) {
            self.assignments.borrow_mut().set(index, Assignment::Known);
        }
        self.scalar_policy::<T>()?;
        Ok(index)
    }

    #[doc(hidden)]
    pub fn discriminator<'n>(&mut self, name: impl Into<Name<'n>>) -> Result<Cow<'de, str>, E> {
        let index = self.claim_attribute::<Cow<'de, str>>(name.into())?;
        self.discriminator = Some(index);
        Ok(self.start.attributes[index].value.clone())
    }

    #[doc(hidden)]
    pub fn xsi_type(&mut self) -> Result<crate::qname::Resolved<'_>, E> {
        let index = self.claim_attribute::<crate::QName>(Name::new(crate::XSI, "type"))?;
        self.discriminator = Some(index);
        Ok(self
            .value_scope()
            .resolve(&self.start.attributes[index].value)?)
    }

    #[doc(hidden)]
    pub fn discard_variant(&mut self) -> Result<(), E> {
        for index in 0..self.start.attributes.len() {
            self.assignments.get_mut().set(index, Assignment::Known);
        }
        self.skip()
    }

    /// Consume an untouched element as a validated, self-contained subtree.
    /// # Errors
    /// Rejects partial reads, malformed markup or exhausted parser limits.
    pub fn raw_element(&mut self) -> Result<crate::RawElement, E> {
        if self.ended || self.initial != self.reader.remaining().len() {
            return Err(E::Unexpected);
        }
        let input = self.context.input;
        let end = input.len() - self.initial;
        let start = self.offset(self.start.tag.qualified) + self.start.tag.qualified.len();
        let empty = input[..end].ends_with("/>");
        let mut attributes = input.as_bytes()[start..end - 1 - usize::from(empty)].to_vec();
        self.reader
            .inherited(&mut attributes, self.start.attributes.len())?;
        self.discard_variant()?;
        let content = &input[end..input.len() - self.reader.remaining().len()];
        let body = if empty {
            Vec::new()
        } else {
            // The validated closing tag is necessarily the final markup.
            content
                .rsplit_once("</")
                .ok_or(E::Unexpected)?
                .0
                .as_bytes()
                .to_vec()
        };
        Ok(crate::RawElement {
            qualified: self.start.tag.qualified.into(),
            namespace: self.name().namespace.into(),
            attributes,
            body,
        })
    }

    /// Decode by the value's own identity. For a field rename, call `T::xml_decode` directly.
    /// # Errors
    /// Rejects a mismatched name or invalid content.
    pub fn decode<T: XmlDecode<'de> + XmlElement>(&mut self) -> Result<T, E> {
        if T::match_name(self.name()) == Match::None {
            return Err(E::Unexpected);
        }
        if let Some(error) = self.failure {
            return Err(error);
        }
        T::xml_decode(self).inspect_err(|&e| self.failure = Some(e))
    }

    fn event(&mut self) -> Result<Option<Event<'de>>, E> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        if self.ended {
            return Ok(None);
        }
        match self.reader.next_event()?.ok_or(E::Missing)? {
            Event::End(_) => {
                self.ended = true;
                Ok(None)
            }
            e => Ok(Some(e)),
        }
    }

    fn next_start(&mut self) -> Result<Option<Element<'de>>, E> {
        if self.failure.is_none()
            && !self.ended
            && let Some(start) = self.reader.direct_start()?
        {
            return Ok(Some(start));
        }
        while let Some(event) = self.event()? {
            match event {
                Event::Start(e) => return Ok(Some(e)),
                Event::Comment(_) | Event::ProcessingInstruction(_) => (),
                Event::Text(t) | Event::CData(t) if t.chars().all(space) => (),
                _ => {
                    self.failure = Some(E::Unexpected);
                    return Err(E::Unexpected);
                }
            }
        }
        Ok(None)
    }

    /// Visit the next child. Skips indentation, comments and processing instructions.
    /// # Errors
    /// Rejects unexpected text, failed callbacks and unconsumed child content.
    pub fn next_child<T>(
        &mut self,
        read: impl FnOnce(&mut ElementReader<'de, '_>) -> Result<T, E>,
    ) -> Result<Option<T>, E> {
        let Some(start) = self.next_start()? else {
            return Ok(None);
        };
        self.visit(start, read).map(Some)
    }

    #[doc(hidden)]
    pub fn unknown_variant(&mut self) -> Result<(), E> {
        while let Some(event) = self.event()? {
            if let Event::Start(child) = event {
                self.visit(child, decode_unknown)?;
            }
        }
        Ok(())
    }

    fn visit<T>(
        &mut self,
        start: Element<'de>,
        read: impl FnOnce(&mut ElementReader<'de, '_>) -> Result<T, E>,
    ) -> Result<T, E> {
        let position = self.children;
        self.children += 1;
        let context = Context {
            input: self.context.input,
            policy: self.context.policy,
            claimed: self.context.claimed,
            overrides: self.context.overrides,
            capture: self.context.capture.as_deref_mut(),
            trace: self.context.trace.as_deref_mut(),
        };
        scope(self.reader, start, context, position, read).inspect_err(|&e| self.failure = Some(e))
    }

    /// Consume the next required child using its own expanded name.
    /// # Errors
    /// Rejects missing, mismatched or invalid children.
    pub fn child<T: XmlDecode<'de> + XmlElement>(&mut self) -> Result<T, E> {
        self.next_child(decode_named)?.ok_or(E::Missing)
    }

    /// Consume a named scalar child.
    /// # Errors
    /// Rejects missing, mismatched or invalid children.
    pub fn value<'n, T: XmlDecodeValue<'de>>(&mut self, name: impl Into<Name<'n>>) -> Result<T, E> {
        let name = name.into();
        self.next_child(|e| {
            if e.start.tag.matches(name) {
                e.text()
            } else {
                Err(E::Unexpected)
            }
        })?
        .ok_or(E::Missing)
    }

    /// Consume the remaining text and CDATA as one value, borrowing a single unchanged segment.
    /// # Errors
    /// Rejects nested markup and invalid scalar values.
    pub fn text<T: XmlDecodeValue<'de>>(&mut self) -> Result<T, E> {
        Ok(self.lexical()?.0)
    }

    pub(crate) fn require_empty(&mut self) -> Result<(), E> {
        while let Some(event) = self.event()? {
            if !matches!(event, Event::Comment(_) | Event::ProcessingInstruction(_)) {
                return Err(E::Unexpected);
            }
        }
        Ok(())
    }

    pub(crate) fn lexical<T: XmlDecodeValue<'de>>(
        &mut self,
    ) -> Result<(T, crate::RawText<'de>), E> {
        if self.ended {
            return Err(E::Unexpected);
        }
        self.scalar_policy::<T>()?;
        if let Some(error) = self.failure {
            return Err(error);
        }
        let (text, raw) = if let Some(value) = self.reader.simple_text()? {
            self.ended = true;
            value
        } else {
            self.text_events()?
        };
        let value = T::decode_value_in(text, self.value_scope())
            .map_err(E::Value)
            .inspect_err(|&e| self.failure = Some(e))?;
        if (self.context.policy.fidelity == Some(Fidelity::Preserved)
            || self.scalar_fidelity.get() == Fidelity::Preserved)
            && let Some(c) = self.context.capture.as_mut()
            && !value.replay_label().is_ok_and(|label| label.is_some())
        {
            c.stack.last_mut().ok_or(E::Unexpected)?.text = Some(raw);
        }
        Ok((value, crate::RawText(raw)))
    }

    /// A list containing a remapped label needs a newly encoded text segment.
    #[doc(hidden)]
    pub fn regenerate_text(&mut self) {
        if let Some(node) = self
            .context
            .capture
            .as_mut()
            .and_then(|c| c.stack.last_mut())
        {
            node.text = None;
        }
    }

    /// Join split text and CDATA while retaining the full lexical span.
    fn text_events(&mut self) -> Result<(Cow<'de, str>, &'de str), E> {
        let source = self.reader.remaining();
        let mut text: Option<Cow<'de, str>> = None;
        loop {
            let before = self.reader.remaining().len();
            let Some(event) = self.event()? else {
                return Ok((
                    text.unwrap_or(Cow::Borrowed("")),
                    &source[..source.len() - before],
                ));
            };
            match event {
                Event::Text(t) | Event::CData(t) => {
                    if let Some(s) = &mut text {
                        s.to_mut().push_str(&t);
                    } else {
                        text = Some(t);
                    }
                }
                Event::Comment(_) | Event::ProcessingInstruction(_) => (),
                _ => {
                    self.failure = Some(E::Unexpected);
                    return Err(E::Unexpected);
                }
            }
        }
    }

    /// Explicitly discard the remainder of a known subtree while validating XML.
    /// Use `unknown` for unmatched children to respect the active policy.
    /// # Errors
    /// Reports malformed XML and exhausted limits.
    pub fn skip(&mut self) -> Result<(), E> {
        if !self.ended && self.failure.is_none() && self.reader.simple_text()?.is_some() {
            self.ended = true;
            return Ok(());
        }
        while let Some(e) = self.event()? {
            if matches!(e, Event::Start(_)) {
                let mut depth = 1usize;
                while depth > 0 {
                    match self.reader.next_event()?.ok_or(E::Missing)? {
                        Event::Start(_) => depth += 1,
                        Event::End(_) => depth -= 1,
                        _ => (),
                    }
                }
            }
        }
        Ok(())
    }
}

// A free function accepts any cursor lifetime chosen by the scoped callback.
fn decode_named<'de, T: XmlDecode<'de> + XmlElement>(
    element: &mut ElementReader<'de, '_>,
) -> Result<T, E> {
    element.decode()
}

fn decode_unknown(element: &mut ElementReader<'_, '_>) -> Result<(), E> {
    element.unknown()
}

/// Inverted path accumulated while a decode error unwinds.
#[derive(Default)]
pub(crate) struct Trace {
    /// Local names from leaf to root.
    names: Vec<alloc::string::String>,

    /// Byte position of the innermost failing element.
    offset: usize,
}

/// Detailed error for callers needing a source location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocatedError {
    /// Original matchable decoder failure.
    pub kind: E,

    /// Zero-based byte position of the token or failing modeled element.
    pub offset: usize,

    /// Slash-separated local names from the root to the failing scope.
    pub path: alloc::string::String,
}
impl core::fmt::Display for LocatedError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} at {} (byte {})", self.kind, self.path, self.offset)
    }
}
impl core::error::Error for LocatedError {}
impl Trace {
    pub(crate) fn error(mut self, kind: E) -> LocatedError {
        self.names.reverse();
        let offset = match kind {
            E::Xml(e) => e.offset,
            E::Unknown { offset, .. } => offset,
            _ => self.offset,
        };
        LocatedError {
            kind,
            offset,
            path: alloc::format!("/{}", self.names.join("/")),
        }
    }
}
