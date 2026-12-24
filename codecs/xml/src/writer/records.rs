//! Incremental typed output. Keep the open path in a private prefix so
//! normal namespace resolution never depends on previously delivered bytes.
use super::{Attributes, Frame, Writer, fit};
use crate::{
    ElementWriter, EncodeError as E, Encoder, Error, ErrorKind as K, Limits, Name, XmlElement,
    XmlEncode, XmlEncodeValue,
};
use alloc::{borrow::Cow, string::String, vec::Vec};
use core::{marker::PhantomData, mem};

/// Required wrapper names and per-part wire budget.
#[must_use]
pub struct RecordEncoderBuilder<T> {
    /// Snapshot of the encoder settings.
    options: Encoder,

    /// Expanded names in root-to-container order.
    path: Vec<(String, String)>,

    /// Maximum bytes per opener, record and trailer.
    window: usize,

    /// Record identity without retaining a value.
    target: PhantomData<fn() -> T>,
}

impl Encoder {
    /// Begin one document of typed direct children. Supply the root through
    /// the container with [`under`](RecordEncoderBuilder::under).
    pub fn records<T: XmlElement + XmlEncode>(&self) -> RecordEncoderBuilder<T> {
        RecordEncoderBuilder {
            options: self.clone(),
            path: Vec::new(),
            window: Limits::default().bytes,
            target: PhantomData,
        }
    }
}

impl<T> RecordEncoderBuilder<T> {
    /// Replace the wrapper path. The last element holds the records.
    pub fn under<'a>(mut self, path: impl IntoIterator<Item = impl Into<Name<'a>>>) -> Self {
        self.path = path
            .into_iter()
            .map(|part| {
                let name = part.into();
                (name.namespace.into(), name.local.into())
            })
            .collect();
        self
    }

    /// Limit each serialized part independently. Defaults to 8 MiB.
    /// Caller storage, scalar conversion scratch and namespace tables are separate.
    pub fn window_bytes(mut self, bytes: usize) -> Self {
        self.window = bytes;
        self
    }

    /// Prepare the wrapper without publishing any bytes.
    /// # Errors
    /// Rejects an empty path, invalid names, zero budget or an oversized opener.
    pub fn build(mut self) -> Result<RecordEncoder<T>, E> {
        if self.path.is_empty() || self.window == 0 {
            return Err(E::InvalidValue);
        }
        let mut scratch = Vec::new();
        let mut w = Writer::configured(&mut scratch, Cow::Owned(self.options));
        // Leave one byte for the final '>' when the first record arrives.
        w.limit = self.window - 1;
        for (ns, local) in &self.path {
            if !w.stack.is_empty() && w.options.indent != 0 {
                w.seal::<true>().map_err(capacity)?;
                let depth = w.stack.len();
                let count = indentation(depth, w.options.indent)?;
                fit(w.out.len(), w.limit, count, "", false).map_err(capacity)?;
                newline(w.out, count);
            }
            w.open::<true>(Name::new(ns, local)).map_err(capacity)?;
        }
        // Wrapper indentation is known up front. Only a record's interior
        // needs deferred mixed-content decisions.
        for frame in &mut w.stack {
            frame.children.clear();
        }
        let trailer = suffix_size(&w.stack, w.options.indent, false, w.options.expand);
        Ok(RecordEncoder {
            options: w.options.into_owned(),
            stack: w.stack,
            container: self.path.pop().ok_or(E::InvalidValue)?,
            attributes: Attributes::default(),
            breaks: Vec::new(),
            spare_children: Vec::new(),
            window: self.window,
            trailer,
            scratch,
            records: 0,
            bytes: 0,
            finished: false,
            target: PhantomData,
        })
    }
}

/// Translate the bounded writer's internal resource error at the public boundary.
fn capacity(error: Error) -> E {
    if error.kind == K::Limit {
        E::InsufficientCapacity
    } else {
        E::Xml(error)
    }
}

fn indentation(depth: usize, indent: u8) -> Result<usize, E> {
    if indent == 0 {
        return Ok(0);
    }
    depth
        .checked_mul(usize::from(indent))
        .and_then(|n| n.checked_add(1))
        .ok_or(E::InsufficientCapacity)
}

/// Append a preflighted line break including its spaces.
fn newline(out: &mut Vec<u8>, count: usize) {
    if count != 0 {
        out.push(b'\n');
        out.resize(out.len() + count - 1, b' ');
    }
}

/// Empty exports may self-close the innermost tag and never indent its end.
fn suffix_size(stack: &[Frame], indent: u8, empty: bool, expand: bool) -> Result<usize, E> {
    let mut size = usize::from(empty);
    for (depth, frame) in stack.iter().enumerate() {
        let container = empty && depth + 1 == stack.len();
        let len = if container && !expand {
            1
        } else {
            let spaces = if container {
                0
            } else {
                indentation(depth, indent)?
            };
            spaces
                .checked_add(frame.name_end - frame.offset + 2)
                .ok_or(E::InsufficientCapacity)?
        };
        size = size.checked_add(len).ok_or(E::InsufficientCapacity)?;
    }
    Ok(size)
}

/// Append complete records to caller-owned buffers and finish one XML document.
/// A failed operation leaves counters and destination bytes unchanged. Reuse or
/// replace the buffer between calls. Retry short writes from the unsent suffix
/// without encoding the same value twice. Dropping the encoder emits nothing.
pub struct RecordEncoder<T> {
    /// Immutable settings, including any sorted prefix preferences.
    options: Encoder,

    /// Wrapper frames refer exclusively to the retained prefix.
    stack: Vec<Frame>,

    /// Expanded name of the attribute owner.
    container: (String, String),

    /// Duplicate detection for the pending container or fresh record.
    attributes: Attributes,

    /// Reusable layout scratch, emptied after each record.
    breaks: Vec<(usize, usize)>,

    /// Indentation offsets recycled between records.
    spare_children: Vec<usize>,

    /// Serialized prefix followed temporarily by a single record.
    scratch: Vec<u8>,

    /// Maximum serialized bytes per part.
    window: usize,

    /// Preflighted nonempty closing length.
    trailer: Result<usize, E>,

    /// Successfully emitted children.
    records: usize,

    /// XML bytes delivered to caller buffers.
    bytes: usize,

    /// Successful finish seals the stream.
    finished: bool,

    /// No reference to an input survives its call.
    target: PhantomData<fn() -> T>,
}

impl<T: XmlElement + XmlEncode> RecordEncoder<T> {
    /// Number of successful record appends.
    #[must_use]
    pub fn records(&self) -> usize {
        self.records
    }

    /// Number of XML bytes appended, excluding transport data.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    fn state_error(&self) -> E {
        E::Xml(Error {
            kind: K::State,
            offset: self.bytes,
        })
    }

    /// Lend storage to the regular writer. Both success and failure return
    /// exactly the original open frames and no record-local assignments.
    fn with_writer<R>(
        &mut self,
        limit: usize,
        operation: impl FnOnce(&mut Writer<'_>) -> Result<R, E>,
    ) -> Result<R, E> {
        let depth = self.stack.len();
        let mut w = Writer {
            attributes: mem::take(&mut self.attributes),
            recent: None,
            options: Cow::Borrowed(&self.options),
            breaks: mem::take(&mut self.breaks),
            spare_children: mem::take(&mut self.spare_children),
            limit,
            out: &mut self.scratch,
            stack: mem::take(&mut self.stack),
            root: true,
        };
        let result = operation(&mut w);
        w.stack.truncate(depth);
        w.stack.last_mut().unwrap().children.clear();
        w.breaks.clear();
        self.stack = w.stack;
        self.breaks = w.breaks;
        self.spare_children = w.spare_children;
        self.attributes = w.attributes;
        result.map_err(|e| match e {
            E::Xml(error) => capacity(error),
            other => other,
        })
    }

    /// Set a typed attribute on the innermost container before the first row.
    /// # Errors
    /// Rejects duplicate, invalid, oversized or late attributes.
    pub fn attribute<'n, V: XmlEncodeValue + ?Sized>(
        &mut self,
        name: impl Into<Name<'n>>,
        value: &V,
    ) -> Result<(), E> {
        if self.finished || self.records != 0 {
            return Err(self.state_error());
        }
        let base = self.scratch.len();
        let names = self.attributes.names.len();
        let prefixes = self.attributes.scalar_prefixes.len();
        let container = mem::take(&mut self.container);
        let result = self.with_writer(self.window - 1, |w| {
            let mut scope = Scoped {
                budget: w.limit,
                writer: w,
                failure: None,
                restore_only: false,
            };
            ElementWriter {
                name: Name::new(&container.0, &container.1),
                writer: &mut scope,
            }
            .attribute(name, value)
        });
        self.container = container;
        if result.is_err() {
            self.scratch.truncate(base);
            self.attributes.names.truncate(names);
            self.attributes.scalar_prefixes.truncate(prefixes);
            self.attributes.slots.clear();
        }
        result
    }

    /// Append a child under its own wire name. The first successful call also
    /// appends the opener. Each of those two parts may use one full window.
    /// # Errors
    /// Rejects failed protocol checks, malformed values, oversized parts,
    /// counter overflow and attempts after completion.
    pub fn encode_into(&mut self, value: &T, out: &mut Vec<u8>) -> Result<(), E> {
        if self.finished {
            return Err(self.state_error());
        }
        let trailer = self.trailer?;
        if trailer > self.window {
            return Err(E::InsufficientCapacity);
        }
        let first = self.records == 0;
        let base = self.scratch.len();
        let pending = if first {
            self.stack.last_mut().ok_or(E::InvalidValue)?.attrs_end = base;
            self.scratch.push(b'>');
            Some(mem::take(&mut self.attributes))
        } else {
            None
        };
        let start = self.scratch.len();
        let from = if first { 0 } else { start };
        let result = self
            .with_writer(start.saturating_add(self.window), |w| {
                let depth = w.stack.len();
                w.bounded_element(value.element_name(), value)?;
                if w.stack.len() != depth {
                    return Err(w.error(K::State).into());
                }
                if w.options.indent != 0 {
                    w.breaks.push((start, depth));
                    w.layout()?;
                }
                Ok(())
            })
            .map_err(|e| match e {
                E::Xml(mut error) => {
                    error.offset = self.bytes.saturating_add(error.offset.saturating_sub(from));
                    E::Xml(error)
                }
                other => other,
            })
            .and_then(|()| {
                let chunk = &self.scratch[from..];
                let bytes = self
                    .bytes
                    .checked_add(chunk.len())
                    .ok_or(E::InsufficientCapacity)?;
                bytes.checked_add(trailer).ok_or(E::InsufficientCapacity)?;
                out.try_reserve(chunk.len())
                    .map_err(|_| E::InsufficientCapacity)?;
                out.extend_from_slice(chunk);
                self.bytes = bytes;
                self.records += 1;
                Ok(())
            });
        self.attributes.clear();
        self.scratch.truncate(start);
        if let Some(attrs) = pending
            && result.is_err()
        {
            self.attributes = attrs;
            self.stack.last_mut().ok_or(E::InvalidValue)?.attrs_end = 0;
            self.scratch.truncate(base);
        }
        result
    }

    /// Close the wrappers, emitting a whole empty document if no record was written.
    /// # Errors
    /// Rejects repeated completion, insufficient space or an oversized empty document.
    pub fn finish_into(&mut self, out: &mut Vec<u8>) -> Result<(), E> {
        if self.finished {
            return Err(self.state_error());
        }
        let empty = self.records == 0;
        let size = if empty {
            suffix_size(&self.stack, self.options.indent, true, self.options.expand)?
                .checked_add(self.scratch.len())
                .ok_or(E::InsufficientCapacity)?
        } else {
            self.trailer?
        };
        if size > self.window {
            return Err(E::InsufficientCapacity);
        }
        let bytes = self
            .bytes
            .checked_add(size)
            .ok_or(E::InsufficientCapacity)?;
        out.try_reserve(size).map_err(|_| E::InsufficientCapacity)?;
        let start = out.len();
        if empty {
            out.extend_from_slice(&self.scratch);
            out.extend_from_slice(if self.options.expand { b">" } else { b"/>" });
        }
        for (depth, frame) in self.stack.iter().enumerate().rev() {
            if empty && depth + 1 == self.stack.len() {
                if !self.options.expand {
                    continue;
                }
            } else {
                newline(out, indentation(depth, self.options.indent)?);
            }
            out.extend_from_slice(b"</");
            out.extend_from_slice(&self.scratch[frame.offset + 1..frame.name_end]);
            out.push(b'>');
        }
        debug_assert_eq!(out.len() - start, size);
        self.bytes = bytes;
        self.finished = true;
        Ok(())
    }
}

/// Guard an element until its codec returns. A codec cannot recover from a
/// partially written operation by ignoring its error and returning success.
struct Scoped<'w, 'a> {
    /// Shared XML primitives for the active record.
    writer: &'w mut Writer<'a>,

    /// First failed operation which may have modified output.
    failure: Option<E>,

    /// Generated spelling exceeded the budget. Only restored markup can fit.
    restore_only: bool,

    /// Space available before writing the provisional start tag.
    budget: usize,
}

impl Scoped<'_, '_> {
    fn write(&mut self, operation: impl FnOnce(&mut Writer<'_>) -> Result<(), E>) -> Result<(), E> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        if self.restore_only {
            return Err(E::InsufficientCapacity);
        }
        let before = self.writer.out.len();
        operation(self.writer).inspect_err(|&e| {
            if before != self.writer.out.len()
                || matches!(
                    e,
                    E::Xml(Error { kind: K::Limit, .. }) | E::InsufficientCapacity
                )
            {
                self.failure = Some(e);
            }
        })
    }
}

impl crate::encode::Contents for Scoped<'_, '_> {
    fn replay_budget(&self) -> usize {
        self.budget
    }
    fn options(&self) -> &Encoder {
        &self.writer.options
    }
    fn namespaces(&self) -> crate::qname::Plan {
        if self.failure.is_some() {
            crate::qname::Plan::default()
        } else {
            self.writer.value_namespaces()
        }
    }
    fn selector(&mut self, label: Name<'_>) -> Result<(), E> {
        self.write(|w| w.write_selector::<true>(label))
    }
    fn declare(&mut self, bindings: crate::qname::Declarations) -> Result<(), E> {
        self.write(|w| Ok(w.declare_values(bindings)?))
    }
    fn lexical(&mut self, text: &str) -> Result<(), E> {
        self.write(|w| Ok(w.validated_text(text)?))
    }
    fn attr(&mut self, name: Name<'_>, text: &str) -> Result<(), E> {
        self.write(|w| Ok(w.write_attribute::<true>(name, text)?))
    }
    fn text(&mut self, text: &str) -> Result<(), E> {
        self.write(|w| Ok(w.write_text::<true>(text)?))
    }
    fn child(&mut self, name: Name<'_>, value: &dyn XmlEncode) -> Result<(), E> {
        self.write(|w| w.bounded_element(name, value))
    }
    fn restore(&mut self, tag: &str, attrs: &[u8], body: &[u8]) -> Result<(), E> {
        self.restore_only = false;
        self.write(|w| Ok(w.restore_tag(tag, attrs, body)?))
    }
}

impl Writer<'_> {
    /// A restored start can be shorter than the generated spelling. In that
    /// case retain just a placeholder frame until restore replaces it.
    pub(crate) fn bounded_element<T: XmlEncode + ?Sized>(
        &mut self,
        name: Name<'_>,
        value: &T,
    ) -> Result<(), E> {
        // Charge the parent's delimiter before computing the child's replay
        // budget. The open wrapper guarantees this cannot be a second root.
        self.seal::<true>()?;
        let start = self.out.len();
        self.validate(name)?;
        let restore_only = match self.open_sealed::<true>(name) {
            Ok(()) => false,
            Err(Error { kind: K::Limit, .. }) => {
                self.out.truncate(start);
                if self.options.indent != 0
                    && let Some(parent) = self.stack.last_mut()
                {
                    parent.children.pop();
                }
                self.open::<true>("x".into())?;
                true
            }
            Err(e) => return Err(e.into()),
        };
        let mut scope = Scoped {
            budget: self.limit - start,
            writer: self,
            failure: None,
            restore_only,
        };
        value.xml_encode(&mut ElementWriter {
            name,
            writer: &mut scope,
        })?;
        if let Some(e) = scope.failure {
            return Err(e);
        }
        if scope.restore_only {
            return Err(E::InsufficientCapacity);
        }
        Ok(self.close::<true>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Match;

    struct Reading;
    impl XmlElement for Reading {
        fn element_name(&self) -> Name<'_> {
            Name::new("urn:r", "Reading")
        }
        fn match_name(name: Name<'_>) -> Match {
            if name == Self.element_name() {
                Match::Exact
            } else {
                Match::None
            }
        }
    }
    impl XmlEncode for Reading {
        fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), E> {
            e.attribute("id", &42u32)?;
            e.value(("urn:r", "Value"), &123u32)
        }
    }

    fn high_water(count: usize, indent: u8) -> [usize; 8] {
        let mut rows = Encoder::new()
            .indent(indent)
            .root_prefix("urn:r", "t")
            .unwrap()
            .records::<Reading>()
            .under(["Report", "Data"])
            .window_bytes(256)
            .build()
            .unwrap();
        let mut batch = Vec::new();
        let mut peak = [0; 8];
        let mut sent = 0;
        for _ in 0..count {
            rows.encode_into(&Reading, &mut batch).unwrap();
            let sample = [
                batch.capacity(),
                rows.scratch.capacity(),
                rows.stack.capacity(),
                rows.breaks.capacity(),
                rows.attributes.names.capacity(),
                rows.stack.last().unwrap().children.capacity(),
                rows.scratch.len(),
                rows.spare_children.capacity(),
            ];
            for (max, bytes) in peak.iter_mut().zip(sample) {
                *max = (*max).max(bytes);
            }
            if batch.len() >= 4096 {
                sent += batch.len();
                batch.clear();
            }
        }
        rows.finish_into(&mut batch).unwrap();
        assert_eq!((rows.records(), rows.bytes()), (count, sent + batch.len()));
        assert!(peak[1] <= 1024 && peak[6] <= 256);
        peak
    }

    #[test]
    fn retained_capacity_is_independent_of_record_count() {
        for indent in [0, 2] {
            assert_eq!(high_water(30_000, indent), high_water(300_000, indent));
        }
    }

    #[test]
    fn counter_overflow_reserves_the_closing_suffix_before_committing() {
        let mut rows = Encoder::new()
            .records::<Reading>()
            .under(["r"])
            .build()
            .unwrap();
        let mut out = Vec::new();
        rows.encode_into(&Reading, &mut out).unwrap();
        let record_size = rows.bytes() - 3;
        rows.bytes = usize::MAX - record_size - 3;
        out.clear();
        assert_eq!(
            rows.encode_into(&Reading, &mut out),
            Err(E::InsufficientCapacity)
        );
        assert_eq!(rows.records(), 1);
        assert_eq!(out, b"");
        rows.bytes -= 1;
        rows.encode_into(&Reading, &mut out).unwrap();
        rows.finish_into(&mut out).unwrap();
        assert_eq!(rows.bytes(), usize::MAX);
    }
}
