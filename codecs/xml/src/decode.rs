use crate::{
    DecodeError as E, Element, Event, Match, Name, Reader, XmlDecodeValue, XmlElement, space,
};
use alloc::borrow::Cow;

/// Decode contents from one bounded element scope.
pub trait XmlDecode<'de>: Sized {
    /// Consume the current element's contents. The caller checks its boundary.
    /// # Errors
    /// Return a decoding error for invalid fields.
    fn xml_decode(element: &mut ElementReader<'de, '_>) -> Result<Self, E>;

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
    from_slice(text.as_bytes())
}

impl<'de> Reader<'de> {
    /// Consume a fresh reader, using its configured limits.
    /// # Errors
    /// Requires exactly one matching root and a valid document suffix.
    pub fn decode_exact<T: XmlDecode<'de> + XmlElement>(mut self) -> Result<T, E> {
        if !self.at_start() {
            return Err(E::Unexpected);
        }
        let root = loop {
            if let Event::Start(element) = self.next_event()?.ok_or(E::Missing)? {
                break element;
            }
        };
        let result = scope(&mut self, root, decode_named::<T>)?;

        // The low-level reader validates the prolog and everything after the root.
        while self.next_event()?.is_some() {}
        Ok(result)
    }
}

/// A cursor restricted to one element. Input borrows can outlive the cursor.
pub struct ElementReader<'de, 'r> {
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
    read: impl FnOnce(&mut ElementReader<'de, '_>) -> Result<T, E>,
) -> Result<T, E> {
    let mut element = ElementReader {
        start,
        reader,
        ended: false,
        failure: None,
    };
    let value = read(&mut element)?;
    if element.next_start()?.is_some() {
        return Err(E::Unexpected);
    }
    Ok(value)
}

impl<'de> ElementReader<'de, '_> {
    /// Name selected by the enclosing codec.
    #[must_use]
    pub fn name(&self) -> Name<'_> {
        self.start.name()
    }

    /// Access attributes in document order.
    #[must_use]
    pub fn attributes(&self) -> &[crate::Attribute<'de>] {
        &self.start.attributes
    }

    /// Read a required scalar attribute. Unqualified names ignore the default namespace.
    /// # Errors
    /// Rejects absent attributes and invalid scalar values.
    pub fn attribute<'n, T: XmlDecodeValue<'de>>(&self, name: impl Into<Name<'n>>) -> Result<T, E> {
        let name = name.into();
        let a = self
            .start
            .attributes
            .iter()
            .find(|a| a.tag.name() == name)
            .ok_or(E::Missing)?;
        Ok(T::decode_value(a.value.clone())?)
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
        let value = scope(self.reader, start, read).inspect_err(|&e| self.failure = Some(e))?;
        Ok(Some(value))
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
            if e.name() == name {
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
        if self.ended {
            return Err(E::Unexpected);
        }
        let mut text: Option<Cow<'de, str>> = None;
        while let Some(event) = self.event()? {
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
        T::decode_value(text.unwrap_or(Cow::Borrowed("")))
            .map_err(E::Value)
            .inspect_err(|&e| self.failure = Some(e))
    }

    /// Discard the remainder of this subtree while still validating XML.
    /// # Errors
    /// Reports malformed XML and exhausted limits.
    pub fn skip(&mut self) -> Result<(), E> {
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
