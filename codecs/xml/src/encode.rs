use crate::{EncodeError, Name, ValueWriter, Writer, XmlElement, XmlEncodeValue};
use alloc::{string::String, vec::Vec};

/// Encode attributes and children inside an element selected by the caller.
pub trait XmlEncode {
    /// Write only the contents of the current element.
    /// # Errors
    /// Propagates scalar and writer failures.
    fn xml_encode(&self, element: &mut ElementWriter<'_>) -> Result<(), EncodeError>;

    /// Emit one document. Override to customize the document boundary.
    /// # Errors
    /// Propagates content and writer failures.
    fn encode_document(&self, writer: &mut Writer<'_>) -> Result<(), EncodeError>
    where
        Self: XmlElement + Sized,
    {
        writer.element(self.element_name(), self)
    }

    /// Write one document through the document hook.
    /// # Errors
    /// Propagates writer and model failures.
    fn encode(&self, out: &mut Writer<'_>) -> Result<(), EncodeError>
    where
        Self: XmlElement + Sized,
    {
        self.encode_document(out)
    }

    /// Append one complete document, rolling back on error.
    /// # Errors
    /// Propagates encoding failures.
    fn encode_into(&self, out: &mut Vec<u8>) -> Result<(), EncodeError>
    where
        Self: XmlElement + Sized,
    {
        crate::Encoder::new().encode_into(self, out)
    }

    /// Write a complete document to a slice without partial writes.
    /// # Errors
    /// Reports insufficient capacity or encoding failure.
    fn encode_slice(&self, out: &mut [u8]) -> Result<usize, EncodeError>
    where
        Self: XmlElement + Sized,
    {
        let bytes = to_vec(self)?;
        out.get_mut(..bytes.len())
            .ok_or(EncodeError::InsufficientCapacity)?
            .copy_from_slice(&bytes);
        Ok(bytes.len())
    }

    /// Encode a complete document to UTF-8 bytes.
    /// # Errors
    /// Propagates document encoding failures.
    fn to_bytes(&self) -> Result<Vec<u8>, EncodeError>
    where
        Self: XmlElement + Sized,
    {
        to_vec(self)
    }

    /// Encode a complete document as text.
    /// # Errors
    /// Propagates document encoding failures.
    fn to_xml(&self) -> Result<String, EncodeError>
    where
        Self: XmlElement + Sized,
    {
        String::from_utf8(to_vec(self)?).map_err(|_| EncodeError::InvalidValue)
    }
}

/// Encode a document using the type's document hook.
/// # Errors
/// Propagates encoding failures and rejects unfinished documents.
pub fn to_vec<T: XmlEncode + XmlElement>(value: &T) -> Result<Vec<u8>, EncodeError> {
    let mut out = Vec::new();
    let mut writer = Writer::new(&mut out);
    value.encode_document(&mut writer)?;
    writer.finish()?;
    Ok(out)
}

/// Hide the output buffer lifetime and expose only balanced operations.
pub(crate) trait Contents {
    fn options(&self) -> &crate::Encoder;
    fn root_prefix(&self, _uri: &str) -> Option<&str> {
        None
    }
    fn namespaces(&self) -> crate::qname::Plan;
    fn declare(&mut self, bindings: crate::qname::Declarations);
    fn lexical(&mut self, text: &str) -> Result<(), EncodeError>;
    fn restore(&mut self, _tag: &str, _attrs: &[u8], _body: &[u8]) -> Result<(), EncodeError> {
        Err(EncodeError::UnmatchedOwner)
    }
    fn attr(&mut self, n: Name<'_>, text: &str) -> Result<(), EncodeError>;
    fn text(&mut self, text: &str) -> Result<(), EncodeError>;
    fn child(&mut self, n: Name<'_>, value: &dyn XmlEncode) -> Result<(), EncodeError>;
}
impl Contents for Writer<'_> {
    fn root_prefix(&self, uri: &str) -> Option<&str> {
        self.root_value_prefix(uri)
    }
    fn namespaces(&self) -> crate::qname::Plan {
        self.value_namespaces()
    }
    fn declare(&mut self, bindings: crate::qname::Declarations) {
        self.declare_values(bindings);
    }
    fn options(&self) -> &crate::Encoder {
        &self.options
    }
    fn lexical(&mut self, text: &str) -> Result<(), EncodeError> {
        Ok(self.validated_text(text)?)
    }
    fn restore(&mut self, tag: &str, attrs: &[u8], body: &[u8]) -> Result<(), EncodeError> {
        Ok(self.restore_tag(tag, attrs, body)?)
    }
    fn attr(&mut self, n: Name<'_>, text: &str) -> Result<(), EncodeError> {
        Ok(self.attribute(n, text)?)
    }
    fn text(&mut self, text: &str) -> Result<(), EncodeError> {
        Ok(self.text(text)?)
    }
    fn child(&mut self, n: Name<'_>, value: &dyn XmlEncode) -> Result<(), EncodeError> {
        self.element(n, value)
    }
}

impl Writer<'_> {
    /// Encode a named element with caller-selected identity.
    /// # Errors
    /// Discard the partial document on error.
    pub fn element<'n, T: XmlEncode + ?Sized>(
        &mut self,
        name: impl Into<Name<'n>>,
        value: &T,
    ) -> Result<(), EncodeError> {
        let name = name.into();
        self.start(name)?;
        value.xml_encode(&mut ElementWriter { writer: self, name })?;
        Ok(self.end()?)
    }
}

/// A balanced encoding scope. Only the parent can close this element.
pub struct ElementWriter<'a> {
    /// Name selected by the parent.
    pub(crate) name: Name<'a>,

    /// Restricted view of the document writer.
    pub(crate) writer: &'a mut dyn Contents,
}

impl ElementWriter<'_> {
    /// Write a single borrowed selector without staging general scalar tokens.
    #[doc(hidden)]
    pub fn xsi_type(&mut self, label: Name<'_>) -> Result<(), EncodeError> {
        crate::qname::validate(label).map_err(|_| EncodeError::InvalidValue)?;
        let attr = Name::new(crate::XSI, "type");
        let mut plan;
        let prefix;
        let (p, pending) = if let Some(root) = self.writer.root_prefix(label.namespace) {
            (root, Vec::new())
        } else {
            plan = self.writer.namespaces();
            prefix = plan.choose(self.writer.options(), label.namespace)?;
            (prefix.as_str(), plan.pending)
        };
        let mut text;
        let value = if p.is_empty() {
            label.local
        } else {
            text = String::with_capacity(p.len() + 1 + label.local.len());
            text.push_str(p);
            text.push(':');
            text.push_str(label.local);
            &text
        };
        self.writer.attr(attr, value)?;
        if !pending.is_empty() {
            self.writer.declare(pending);
        }
        Ok(())
    }

    #[doc(hidden)]
    #[must_use]
    pub fn numeric_booleans(&self) -> bool {
        self.writer.options().numeric
    }

    /// Expanded name selected by the enclosing codec.
    #[must_use]
    pub fn name(&self) -> Name<'_> {
        self.name
    }

    /// Write a scalar attribute before children.
    /// # Errors
    /// Returns scalar errors or invalid attribute operations.
    pub fn attribute<'n, T: XmlEncodeValue + ?Sized>(
        &mut self,
        name: impl Into<Name<'n>>,
        value: &T,
    ) -> Result<(), EncodeError> {
        ValueWriter::render(value, self.writer, |writer, text, plan| {
            writer.attr(name.into(), text)?;
            if !plan.is_empty() {
                writer.declare(plan);
            }
            Ok(())
        })
    }

    /// Escape and write a scalar as text.
    /// # Errors
    /// Returns scalar errors or invalid content.
    pub fn text<T: XmlEncodeValue + ?Sized>(&mut self, value: &T) -> Result<(), EncodeError> {
        ValueWriter::render(value, self.writer, |writer, text, plan| {
            if !plan.is_empty() {
                writer.declare(plan);
            }
            writer.text(text)
        })
    }

    /// Emit a scalar as CDATA, splitting delimiters and preserving carriage returns.
    /// # Errors
    /// Reports invalid values and XML characters.
    pub fn cdata<T: XmlEncodeValue + ?Sized>(&mut self, value: &T) -> Result<(), EncodeError> {
        ValueWriter::render(value, self.writer, |writer, text, plan| {
            let body = crate::lexical::cdata(text)?;
            if !plan.is_empty() {
                writer.declare(plan);
            }
            writer.lexical(&body)
        })
    }

    /// Write a nested value using the field's name.
    /// # Errors
    /// Propagates child encoding failures.
    pub fn element<'n, T: XmlEncode>(
        &mut self,
        name: impl Into<Name<'n>>,
        value: &T,
    ) -> Result<(), EncodeError> {
        self.writer.child(name.into(), value)
    }

    /// Write a child using its own expanded name.
    /// # Errors
    /// Propagates child encoding failures.
    pub fn child<T: XmlEncode + XmlElement>(&mut self, value: &T) -> Result<(), EncodeError> {
        self.element(value.element_name(), value)
    }

    /// Write one named child containing a scalar.
    /// # Errors
    /// Propagates scalar and writer failures.
    pub fn value<'n, T: XmlEncodeValue + ?Sized>(
        &mut self,
        name: impl Into<Name<'n>>,
        value: &T,
    ) -> Result<(), EncodeError> {
        self.element(name, &Scalar(value))
    }
}

/// Select scalar encoding explicitly, even for a type with a structured codec.
struct Scalar<'a, T: ?Sized>(&'a T);
impl<T: XmlEncodeValue + ?Sized> XmlEncode for Scalar<'_, T> {
    fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
        e.text(self.0)
    }
}

/// Adapter for named CDATA fields.
#[doc(hidden)]
pub struct CData<'a, T: ?Sized>(pub &'a T);
impl<T: XmlEncodeValue + ?Sized> XmlEncode for CData<'_, T> {
    fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
        e.cdata(self.0)
    }
}
