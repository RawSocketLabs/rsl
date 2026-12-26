//! Incremental selection outside records, complete typed decoding inside them.
use super::{Event, Frame, Reader, Tag, Uri};
use crate::{
    DecodeError as E, Decoder, Error, ErrorKind as K, ExtensionPolicy, Fidelity, Limits, Match,
    Name, QName, ReceiveBuffer, Stream, ValueScope, XmlDecode, XmlDecodeValue, XmlElement,
    policy::Policy,
    qname::Shared,
    space,
    stream::{Terminator, span, tag_span},
};
use alloc::{borrow::Cow, string::String, vec::Vec};
use core::marker::PhantomData;

fn error(kind: K, offset: usize) -> E {
    E::Xml(Error { kind, offset })
}

/// Convert token-relative diagnostics to positions in the original document.
fn absolute(mut e: E, base: usize) -> E {
    if let E::Xml(Error { offset, .. }) | E::Unknown { offset, .. } = &mut e {
        *offset = offset.saturating_add(base);
    }
    e
}

/// Configuration for one document and one required container.
#[must_use]
pub struct RecordStreamBuilder<T> {
    /// Cumulative limits and policy overrides.
    decoder: Decoder,

    /// Fully qualified path, including the document root.
    path: Result<Vec<QName>, E>,

    /// Maximum pending input in bytes.
    window: usize,

    /// Record type selected by the caller.
    target: PhantomData<fn() -> T>,
}

impl Decoder {
    /// Select owned direct children of a single container. Call
    /// [`under`](RecordStreamBuilder::under) to supply its path from the root.
    pub fn records<T: XmlElement + for<'de> XmlDecode<'de>>(&self) -> RecordStreamBuilder<T> {
        RecordStreamBuilder {
            decoder: *self,
            path: Err(E::Missing),
            window: self.limits.bytes,
            target: PhantomData,
        }
    }
}

impl<T> RecordStreamBuilder<T> {
    /// Replace the path with expanded names, root first, excluding the record.
    pub fn under<'a>(mut self, path: impl IntoIterator<Item = impl Into<Name<'a>>>) -> Self {
        let mut names = Vec::new();
        self.path = path
            .into_iter()
            .try_for_each(|part| {
                if names.len() >= self.decoder.limits.depth {
                    return Err(E::InvalidLimits);
                }
                names.push(QName::try_from(part.into())?);
                Ok(())
            })
            .map(|()| names);
        self
    }

    /// Bound pending input and separately bound retained ancestor and metadata
    /// strings. Each budget defaults to and cannot exceed [`Limits::bytes`].
    pub fn window_bytes(mut self, bytes: usize) -> Self {
        self.window = bytes.min(self.decoder.limits.bytes);
        self
    }

    /// Create a new single-document stream, allocating receive storage on demand.
    /// # Errors
    /// Rejects missing or invalid paths, a zero window and capture policies.
    pub fn build(self) -> Result<RecordStream<T>, E> {
        let path = self.path?;
        if path.is_empty() {
            return Err(E::Missing);
        }
        if self.window == 0 {
            return Err(E::InvalidLimits);
        }
        if self.decoder.policy.retains() {
            return Err(E::PolicyConflict);
        }
        let mut buffer = self.decoder;
        buffer.limits.bytes = self.window;
        Ok(RecordStream {
            input: buffer.stream(),
            outer: Outer {
                path,
                limits: self.decoder.limits,
                policy: self.decoder.policy,
                window: self.window,
                ..Outer::default()
            },
            detached: self.decoder.limits.bytes,
            token: Token::default(),
            selected: false,
            failure: None,
            target: PhantomData,
        })
    }
}

/// Shared prefix and URI. Both survive receive-buffer compaction.
type Binding = (Shared<str>, Shared<str>);

fn bindings(scope: &[Binding]) -> Vec<(&str, Uri<'_>)> {
    scope
        .iter()
        .map(|(p, u)| (p.as_ref(), Uri::Literal(u)))
        .collect()
}

/// Start the scalar cache with declarations already owned by the container.
/// The record reader truncates local entries when leaving each scope.
fn qnames(scope: &[Binding]) -> Vec<Option<Shared<str>>> {
    scope.iter().map(|(_, u)| Some(u.clone())).collect()
}

/// Retained namespace, local name and normalized value of a container attribute.
type Metadata = (Option<Shared<str>>, String, String);

/// Counts and container attributes available after successful document completion.
#[derive(Default, Debug)]
pub struct RecordSummary {
    /// Number of records delivered.
    pub records: usize,

    /// Document size including the prolog and epilog.
    pub bytes: usize,

    /// Expanded attribute names and normalized values.
    attributes: Vec<Metadata>,

    /// Namespace context for scalar attributes.
    scope: Vec<Binding>,

    /// Runtime overrides for scalar fidelity.
    policy: Policy,
}

impl RecordSummary {
    /// Decode a required container attribute. A bare name is unqualified.
    /// # Errors
    /// Reports missing attributes, invalid scalar values or a capture requirement.
    pub fn attribute<'a, 'n, V: XmlDecodeValue<'a>>(
        &'a self,
        name: impl Into<Name<'n>>,
    ) -> Result<V, E> {
        let name = name.into();
        let (_, _, value) = self
            .attributes
            .iter()
            .find(|(ns, local, _)| Name::new(ns.as_deref().unwrap_or_default(), local) == name)
            .ok_or(E::Missing)?;
        if V::value_config()
            .policy
            .overlay(self.policy)
            .fidelity
            .unwrap_or_default()
            != Fidelity::Semantic
        {
            return Err(E::PolicyConflict);
        }
        Ok(V::decode_value_in(
            Cow::Borrowed(value),
            ValueScope {
                bindings: &bindings(&self.scope),
                cache: &crate::qname::Cache::new(qnames(&self.scope)),
            },
        )?)
    }
}

/// One open element outside selected records.
struct Open {
    /// Lexical spelling required by the end tag.
    name: String,

    /// Prefix stack restoration point.
    base: usize,

    /// This element belongs to the anchored path.
    matched: bool,
}

/// Persistent context for the enclosing document and skipped subtrees.
#[derive(Default)]
struct Outer {
    /// Required chain of expanded names.
    path: Vec<QName>,

    /// Number of path steps already seen, even after they close.
    found: usize,

    /// Open ancestor and skipped element names.
    stack: Vec<Open>,

    /// Ordered declarations, including shadowed bindings.
    scope: Vec<Binding>,

    /// URI cache shared by every selected child of the single container.
    qnames: Vec<Option<Shared<str>>>,

    /// String storage retained across tokens.
    retained: usize,

    /// Independent limit on retained and pending bytes.
    window: usize,

    /// Remaining document allowances.
    limits: Limits,

    /// Decoder-wide settings.
    policy: Policy,

    /// Provisional metadata and absolute byte cursor.
    summary: RecordSummary,

    /// The initial UTF-8 BOM has already been consumed.
    bom: bool,

    /// Length of a prolog or epilog whitespace run spanning refills.
    whitespace: usize,
}

impl Outer {
    fn charge(&mut self, bytes: usize) -> Result<(), E> {
        if bytes > self.window - self.retained {
            return Err(error(K::Limit, 0));
        }
        self.retained += bytes;
        Ok(())
    }

    fn close(&mut self) {
        if self.container() {
            self.qnames.clear();
        }
        let open = self.stack.pop().expect("reader matched the open name");
        self.retained -= open.name.len();
        for (i, (prefix, uri)) in self.scope.drain(open.base..).enumerate() {
            // Container declarations and their ancestors live on in the summary.
            if !open.matched || open.base + i >= self.summary.scope.len() {
                self.retained -= prefix.len() + uri.len();
            }
        }
    }

    fn container(&self) -> bool {
        self.stack.len() == self.path.len() && self.stack.last().is_some_and(|s| s.matched)
    }

    /// Recognize a record with no local declarations and at most one
    /// unqualified literal attribute. All other tags go through the full
    /// reader so malformed starts still fail before the record is complete.
    fn simple_record<T: XmlElement>(&self, bytes: &[u8]) -> Option<usize> {
        let mut tail = core::str::from_utf8(bytes.strip_prefix(b"<")?).ok()?;
        let (name, prefix) = super::start_name(&mut tail).ok()?;
        if tail.starts_with(space) {
            tail = tail.trim_start_matches(space);
            if !matches!(tail, ">" | "/>") {
                if self.limits.attributes == 0 {
                    return None;
                }
                let (key, value) = super::assignment(&mut tail).ok()?;
                if key == "xmlns"
                    || !crate::ncname(key)
                    || value.contains('&')
                    || crate::invalid_character(value).is_some()
                {
                    return None;
                }
                tail = tail.trim_start_matches(space);
            }
        }
        if !matches!(tail, ">" | "/>") {
            return None;
        }
        let local = &name[prefix.len() + usize::from(!prefix.is_empty())..];
        let uri = if prefix == "xml" {
            crate::XML
        } else if let Some((_, uri)) = self.scope.iter().rev().find(|(p, _)| p.as_ref() == prefix) {
            uri
        } else if prefix.is_empty() {
            ""
        } else {
            return None;
        };
        (T::match_name(Name::new(uri, local)) != Match::None).then_some(name.len())
    }

    /// Restore just the immediate parent and the active namespace bindings.
    fn reader<'a>(&'a self, bytes: &'a [u8]) -> Result<Reader<'a>, E> {
        let mut limits = self.limits;
        limits.depth -= self.stack.len().saturating_sub(1);
        let mut reader = Reader::with_limits(bytes, limits);
        if let Some(e) = reader.failure {
            return Err(e.into());
        }
        reader.root = self.found > 0;
        if let Some(parent) = self.stack.last() {
            reader.stack.push(Frame {
                tag: Tag {
                    qualified: &parent.name,
                    uri: Uri::Literal(""),
                },
                base: 0,
            });
        }
        if !bytes.starts_with(b"</") && bytes.starts_with(b"<") {
            reader.bindings = bindings(&self.scope);
        }
        Ok(reader)
    }

    /// Share attribute namespaces with the declarations charged to the window.
    fn metadata(&self, element: super::Element<'_>, locals: &[Binding]) -> Vec<Metadata> {
        let declarations = self.scope.iter().chain(locals).rev();
        element
            .attributes
            .into_iter()
            .map(|a| {
                let uri = a.tag.qualified.split_once(':').map(|(prefix, _)| {
                    if prefix == "xml" {
                        return Shared::from(crate::XML);
                    }
                    let (_, uri) = declarations
                        .clone()
                        .find(|(p, _)| p.as_ref() == prefix)
                        .expect("reader resolved the attribute");
                    uri.clone()
                });
                (uri, String::from(a.tag.name().local), a.value.into_owned())
            })
            .collect()
    }

    /// Reborrow a single complete token with the immediate parent for matching
    /// end tags. Older frames remain owned and count against the depth budget.
    fn token<T: XmlElement>(&mut self, bytes: &[u8]) -> Result<Option<usize>, E> {
        // A complete indentation token has no effect on element or namespace state.
        if bytes
            .iter()
            .all(|&b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        {
            return if bytes.len() > self.limits.text {
                Err(error(K::Limit, 0))
            } else {
                Ok(None)
            };
        }
        if self.container()
            && let Some(len) = self.simple_record::<T>(bytes)
        {
            return Ok(Some(len));
        }
        let mut reader = self.reader(bytes)?;
        let first = self.summary.bytes == usize::from(self.bom) * 3;
        let event = reader.advance_token(first).map_err(|k| error(k, 0))?;
        match event {
            Some(Event::Start(element)) => {
                let depth = self.stack.len();
                let name = element.name();
                if self.container() {
                    if T::match_name(name) != Match::None {
                        return Ok(Some(element.tag.qualified.len()));
                    }
                    if self.policy.elements == Some(ExtensionPolicy::Deny) {
                        return Err(E::Unknown {
                            attribute: false,
                            offset: 0,
                            length: element.tag.qualified.len(),
                        });
                    }
                }
                let matched = self.stack.last().is_none_or(|s| s.matched)
                    && self.path.get(depth).is_some_and(|p| p.name() == name);
                if matched {
                    if self.found > depth {
                        return Err(E::Duplicate);
                    }
                } else if depth == 0 {
                    return Err(E::Unexpected);
                }

                let locals: Vec<Binding> = reader
                    .local()
                    .iter()
                    .map(|(p, u)| (Shared::from(*p), Shared::from(u.as_ref())))
                    .collect();
                let empty = reader.empty;
                let open = Open {
                    name: element.tag.qualified.into(),
                    base: self.scope.len(),
                    matched,
                };
                let metadata = (matched && depth + 1 == self.path.len())
                    .then(|| self.metadata(element, &locals));
                self.limits.elements -= 1;
                self.found += usize::from(matched);
                for (prefix, uri) in locals {
                    self.charge(prefix.len() + uri.len())?;
                    self.scope.push((prefix, uri));
                }
                self.charge(open.name.len())?;
                self.stack.push(open);
                if let Some(attrs) = metadata {
                    self.summary.scope.clone_from(&self.scope);
                    self.qnames = qnames(&self.scope);
                    self.summary.policy = self.policy;
                    for (_, local, value) in &attrs {
                        self.charge(local.len() + value.len())?;
                    }
                    self.summary.attributes = attrs;
                }
                if empty {
                    self.close();
                }
                Ok(None)
            }
            Some(Event::End(_)) => {
                self.close();
                Ok(None)
            }
            Some(Event::Text(text) | Event::CData(text))
                if self.container() && !text.chars().all(space) =>
            {
                Err(E::Unexpected)
            }
            _ => Ok(None),
        }
    }
}

/// Resumable lexical boundary for one token outside a selected record.
#[derive(Default)]
struct Token {
    /// First byte not scanned, relative to the pending slice.
    pos: usize,

    /// Active single or double quote within a tag.
    quote: u8,
}

impl Token {
    fn scan(&mut self, input: &[u8]) -> Result<Option<usize>, E> {
        if !input.starts_with(b"<") {
            self.pos += span(&input[self.pos..], |b| b == b'<');
            return Ok((self.pos < input.len()).then_some(self.pos));
        }
        if input.len() < 2 {
            return Ok(None);
        }
        let end = if input.starts_with(b"<?") {
            Terminator::Instruction
        } else if input.starts_with(b"<!--") {
            Terminator::Comment
        } else if input.starts_with(b"<![CDATA[") {
            Terminator::CData
        } else if input.starts_with(b"<!") {
            if b"<!--".starts_with(input) || b"<![CDATA[".starts_with(input) {
                return Ok(None);
            }
            return Err(error(K::Unsupported, 0));
        } else {
            self.pos = self.pos.max(1);
            while self.pos < input.len() {
                self.pos += tag_span(&input[self.pos..], self.quote);
                let Some(&ch) = input.get(self.pos) else {
                    break;
                };
                self.pos += 1;
                match ch {
                    b'<' => return Err(error(K::Syntax, self.pos - 1)),
                    b'>' => return Ok(Some(self.pos)),
                    _ if self.quote == 0 => self.quote = ch,
                    _ => self.quote = 0,
                }
            }
            return Ok(None);
        };
        let boundary = end.boundary(input, self.pos);
        self.pos = boundary.unwrap_or(input.len());
        Ok(boundary)
    }
}

/// Incrementally decode one document. Drain [`next_owned`](Self::next_owned)
/// after each receive. Stage effects until [`finish`](Self::finish) succeeds
/// and any application-level checks on the summary pass.
pub struct RecordStream<T> {
    /// Window and resumable framing for the selected child.
    input: Stream,

    /// Document context surviving buffer compaction.
    outer: Outer,

    /// Remaining budget for namespace copies in detached values.
    detached: usize,

    /// Outer lexical progress.
    token: Token,

    /// The pending bytes begin with a matching record.
    selected: bool,

    /// Latched failure or sealed after successful completion.
    failure: Option<E>,

    /// Owned result type.
    target: PhantomData<fn() -> T>,
}

impl<T: XmlElement + for<'de> XmlDecode<'de>> RecordStream<T> {
    /// Append all bytes or none. Drain between receives.
    /// # Errors
    /// A full window is recoverable. Split the chunk or use `receive_buffer`.
    pub fn receive(&mut self, chunk: &[u8]) -> Result<(), E> {
        if let Some(e) = self.failure {
            return Err(e);
        }
        self.input
            .receive(chunk)
            .map_err(|e| absolute(e, self.outer.summary.bytes))
    }

    /// Lend up to `max` initialized bytes, clipped to the pending window.
    /// Only committed bytes are visible to the decoder.
    /// # Errors
    /// Reports a zero request, full window, allocation failure or prior error.
    pub fn receive_buffer(&mut self, max: usize) -> Result<ReceiveBuffer<'_>, E> {
        if let Some(e) = self.failure {
            return Err(e);
        }
        let base = self.outer.summary.bytes;
        let mut buffer = self
            .input
            .receive_buffer(max)
            .map_err(|e| absolute(e, base))?;
        buffer.rebase(base);
        Ok(buffer)
    }

    /// Deliver one provisional record, or `None` when no more are ready.
    /// # Errors
    /// Malformed XML, selection errors, excessive records and model failures latch.
    pub fn next_owned(&mut self) -> Result<Option<T>, E> {
        self.advance(false)
    }

    /// Verify EOF and return counts and container attributes. Success seals the stream.
    /// # Errors
    /// Drain after `Undrained`, or supply more data after `Xml(Incomplete)`.
    /// Other parser and selection errors latch.
    pub fn finish(&mut self) -> Result<RecordSummary, E> {
        self.advance(true)?;
        if !self.input.remaining().is_empty()
            || !self.outer.stack.is_empty()
            || self.outer.found == 0
        {
            return Err(error(
                K::Incomplete,
                self.outer.summary.bytes + self.input.remaining().len(),
            ));
        }
        if self.outer.found != self.outer.path.len() {
            self.failure = Some(E::Missing);
            return Err(E::Missing);
        }
        self.failure = Some(E::Unexpected);
        Ok(core::mem::take(&mut self.outer.summary))
    }

    fn discard(&mut self, len: usize) {
        self.input.discard(len);
        self.outer.summary.bytes += len;
        self.outer.limits.bytes -= len;
        self.token = Token::default();
    }

    fn advance(&mut self, eof: bool) -> Result<Option<T>, E> {
        if let Some(e) = self.failure {
            return Err(e);
        }
        self.drive(eof).map_err(|e| {
            let e = absolute(e, self.outer.summary.bytes);
            if !eof || e != E::Undrained {
                self.failure = Some(e);
            }
            e
        })
    }

    fn drive(&mut self, eof: bool) -> Result<Option<T>, E> {
        while !self.input.remaining().is_empty() {
            let mut limits = self.outer.limits;
            limits.bytes = limits.bytes.min(self.outer.window);
            if self.selected {
                limits.depth -= self.outer.stack.len();
                let Some((len, checked)) = self.input.record_boundary(limits)? else {
                    break;
                };
                if eof {
                    return Err(E::Undrained);
                }
                let mut reader =
                    Reader::with_checked_prefix(&self.input.remaining()[..len], limits, checked);
                reader.bindings = bindings(&self.outer.scope);
                *reader.qnames.get_mut() = core::mem::take(&mut self.outer.qnames);
                reader.detached = self.detached;
                let value = reader.document(self.outer.policy, None, None)?;
                self.outer.qnames = reader.qnames.into_inner();
                self.detached = reader.detached;
                self.outer.limits.elements = reader.limits.elements;
                self.outer.summary.records += 1;
                self.selected = false;
                self.discard(len);
                return Ok(Some(value));
            }
            let pending = self.input.remaining();
            let bytes = &pending[..pending.len().min(limits.bytes)];
            if bytes.is_empty() {
                return Err(error(K::Limit, 0));
            }
            if self.outer.summary.bytes == 0 && bytes.starts_with(&[0xef]) {
                if bytes.starts_with(b"\xef\xbb\xbf") {
                    self.outer.bom = true;
                    self.discard(3);
                    continue;
                }
                if !b"\xef\xbb\xbf".starts_with(bytes) {
                    return Err(error(K::Character, 0));
                }
            } else if self.outer.stack.is_empty() && bytes[0] != b'<' {
                let n = bytes
                    .iter()
                    .take_while(|b| matches!(b, b' ' | b'\r' | b'\n' | b'\t'))
                    .count();
                if n > 0 {
                    let remaining = limits.text - self.outer.whitespace;
                    if n > remaining {
                        return Err(error(K::Limit, remaining));
                    }
                    self.outer.whitespace += n;
                    self.discard(n);
                    continue;
                }
                match core::str::from_utf8(&bytes[..bytes.len().min(4)]) {
                    Err(e) if e.valid_up_to() == 0 && e.error_len().is_none() => (),
                    Err(e) if e.valid_up_to() == 0 => return Err(error(K::Character, 0)),
                    _ => return Err(error(K::Syntax, 0)),
                }
            } else if let Some(len) = self.token.scan(bytes)? {
                self.outer.whitespace = 0;
                if let Some(name_len) = self.outer.token::<T>(&bytes[..len])? {
                    limits.depth -= self.outer.stack.len();
                    self.input.begin_record(len, name_len, limits)?;
                    self.selected = true;
                } else {
                    self.discard(len);
                }
                continue;
            }
            if bytes.len() == limits.bytes {
                return Err(error(K::Limit, bytes.len()));
            }
            break;
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ElementReader;

    struct Number(u32);

    impl XmlElement for Number {
        fn element_name(&self) -> Name<'_> {
            Name::new("urn:feed", "n")
        }
        fn match_name(name: Name<'_>) -> Match {
            if name == Name::new("urn:feed", "n") {
                Match::Exact
            } else {
                Match::None
            }
        }
    }
    impl<'de> XmlDecode<'de> for Number {
        fn xml_decode(element: &mut ElementReader<'de, '_>) -> Result<Self, E> {
            Ok(Self(element.text()?))
        }
    }

    /// Feed fixed-width rows without ever materializing the source document.
    fn high_water(rows: usize, direct: bool) -> [usize; 7] {
        let mut stream = Decoder::builder()
            .limits(Limits {
                elements: rows + 1,
                bytes: 32 * rows,
                ..Limits::default()
            })
            .build()
            .unwrap()
            .records::<Number>()
            .under(["feed"])
            .window_bytes(512)
            .build()
            .unwrap();
        stream
            .receive(br#"<feed xmlns:f="urn:feed" version="1">"#)
            .unwrap();
        assert!(stream.next_owned().unwrap().is_none());
        let block = b"<f:n>12345</f:n>".repeat(20);
        let mut peak = [0; 7];
        let mut sum = 0u64;
        for _ in 0..rows / 20 {
            if direct {
                let mut out = stream.receive_buffer(512).unwrap();
                out[..block.len()].copy_from_slice(&block);
                out.commit(block.len()).unwrap();
            } else {
                stream.receive(&block).unwrap();
            }
            while let Some(row) = stream.next_owned().unwrap() {
                sum += u64::from(row.0);
                let (bytes, frames) = stream.input.storage();
                let outer = &stream.outer;
                let sample = [
                    bytes,
                    frames,
                    outer.stack.capacity(),
                    outer.scope.capacity(),
                    outer.retained,
                    outer.summary.attributes.capacity(),
                    outer.qnames.capacity(),
                ];
                for (max, value) in peak.iter_mut().zip(sample) {
                    *max = (*max).max(value);
                }
            }
        }
        stream.receive(b"</feed>").unwrap();
        assert_eq!(stream.finish().unwrap().records, rows);
        assert_eq!(sum, 12345 * rows as u64);
        assert!(peak[0] <= 512 && peak[4] <= 512);
        peak
    }

    #[test]
    fn tenfold_row_growth_keeps_the_same_storage() {
        for direct in [false, true] {
            assert_eq!(high_water(30_000, direct), high_water(300_000, direct));
        }
    }

    #[test]
    fn one_byte_feeds_resume_at_the_first_unexamined_byte() {
        for input in [
            b"<!--".as_slice(),
            b"<?pi ",
            b"<skip x='",
            b"<![CDATA[",
            b" ",
        ] {
            let mut token = Token::default();
            let mut bytes = input.to_vec();
            bytes.resize(input.len() + 4096, b'x');
            for end in input.len()..=bytes.len() {
                assert_eq!(token.scan(&bytes[..end]), Ok(None));
                assert_eq!(token.pos, end);
            }
        }
    }
}
