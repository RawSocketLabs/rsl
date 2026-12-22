use crate::{Error, ErrorKind as K, Name, XML, XMLNS, character, ncname};
use alloc::{format, string::String, vec::Vec};

/// One open output element.
struct Frame {
    /// Buffer position before the opening delimiter.
    offset: usize,

    /// Serialized name for the end tag.
    name: String,

    /// Expanded attribute names, retained until the start tag closes.
    attributes: Vec<(String, String)>,

    /// A restored start tag already contains its complete attribute set.
    restored: bool,

    /// Start tag can still accept attributes.
    pending: bool,
}

/// Writes a single document to a caller-owned buffer, appending to existing bytes.
/// Generated prefixes are scoped to their declaring tag.
pub struct Writer<'a> {
    /// Output storage.
    out: &'a mut Vec<u8>,

    /// Open element stack.
    stack: Vec<Frame>,

    /// The root was already started.
    root: bool,
}

pub(crate) fn escape(out: &mut Vec<u8>, s: &str, attr: bool) {
    for b in s.bytes() {
        match b {
            b'&' => out.extend_from_slice(b"&amp;"),
            b'<' => out.extend_from_slice(b"&lt;"),
            b'>' => out.extend_from_slice(b"&gt;"),
            b'"' if attr => out.extend_from_slice(b"&quot;"),
            b'\r' => out.extend_from_slice(b"&#13;"),
            b'\n' if attr => out.extend_from_slice(b"&#10;"),
            b'\t' if attr => out.extend_from_slice(b"&#9;"),
            _ => out.push(b),
        }
    }
}

impl<'a> Writer<'a> {
    /// Append a new document.
    #[must_use]
    pub fn new(out: &'a mut Vec<u8>) -> Self {
        Self {
            out,
            stack: Vec::new(),
            root: false,
        }
    }
    pub(crate) fn replay(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if self.root {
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
        let Some(f) = self
            .stack
            .last_mut()
            .filter(|f| !f.restored && f.pending && f.attributes.is_empty())
        else {
            return Err(self.error(K::State));
        };
        self.out.truncate(f.offset + 1);
        f.restored = true;
        f.name = tag.into();
        self.out.extend_from_slice(tag.as_bytes());
        self.out.extend_from_slice(attrs);
        if !body.is_empty() {
            self.seal();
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
        if n.namespace == XMLNS || !n.namespace.chars().all(character) {
            return Err(self.error(K::Namespace));
        }
        Ok(())
    }

    fn seal(&mut self) {
        if let Some(f) = self.stack.last_mut().filter(|f| f.pending) {
            self.out.push(b'>');
            f.pending = false;
            f.attributes = Vec::new();
        }
    }
    fn binding(&mut self, prefix: &str, ns: &str) {
        self.out.extend_from_slice(b" xmlns:");
        self.out.extend_from_slice(prefix.as_bytes());
        self.out.extend_from_slice(b"=\"");
        escape(self.out, ns, true);
        self.out.push(b'"');
    }

    /// Open a child or the document root.
    /// # Errors
    /// Rejects invalid names and multiple roots.
    pub fn start<'n>(&mut self, name: impl Into<Name<'n>>) -> Result<(), Error> {
        let n = name.into();
        self.validate(n)?;
        if self.root && self.stack.is_empty() {
            return Err(self.error(K::State));
        }
        self.root = true;
        self.seal();
        let name = match n.namespace {
            "" => String::from(n.local),
            XML => format!("xml:{}", n.local),
            _ => format!("n:{}", n.local),
        };
        let offset = self.out.len();
        self.out.push(b'<');
        self.out.extend_from_slice(name.as_bytes());
        if !matches!(n.namespace, "" | XML) {
            self.binding("n", n.namespace);
        }
        self.stack.push(Frame {
            offset,
            name,
            attributes: Vec::new(),
            restored: false,
            pending: true,
        });
        Ok(())
    }

    /// Append an ordinary attribute before any children or text.
    /// # Errors
    /// Rejects invalid, reserved, duplicate or misplaced attributes.
    pub fn attribute<'n>(&mut self, name: impl Into<Name<'n>>, value: &str) -> Result<(), Error> {
        let n = name.into();
        self.validate(n)?;
        if n.namespace.is_empty() && n.local == "xmlns" {
            return Err(self.error(K::Namespace));
        }
        if !value.chars().all(character) {
            return Err(self.error(K::Character));
        }
        let Some(f) = self.stack.last_mut().filter(|f| f.pending && !f.restored) else {
            return Err(self.error(K::State));
        };
        if f.attributes
            .iter()
            .any(|(uri, l)| uri == n.namespace && l == n.local)
        {
            return Err(self.error(K::Duplicate));
        }
        f.attributes.push((n.namespace.into(), n.local.into()));
        let index = f.attributes.len();
        match n.namespace {
            "" => self.out.push(b' '),
            XML => self.out.extend_from_slice(b" xml:"),
            ns => {
                let prefix = format!("a{index}");
                self.binding(&prefix, ns);
                self.out.extend_from_slice(format!(" {prefix}:").as_bytes());
            }
        }
        self.out.extend_from_slice(n.local.as_bytes());
        self.out.extend_from_slice(b"=\"");
        escape(self.out, value, true);
        self.out.push(b'"');
        Ok(())
    }

    /// Write escaped character data.
    /// # Errors
    /// Rejects invalid characters or text outside an element.
    pub fn text(&mut self, text: &str) -> Result<(), Error> {
        if self.stack.is_empty() {
            return Err(self.error(K::State));
        }
        if !text.chars().all(character) {
            return Err(self.error(K::Character));
        }
        self.seal();
        escape(self.out, text, false);
        Ok(())
    }

    /// Close the most recent element.
    /// # Errors
    /// Rejects an unmatched end.
    pub fn end(&mut self) -> Result<(), Error> {
        let f = self.stack.pop().ok_or_else(|| self.error(K::State))?;
        if f.pending {
            self.out.extend_from_slice(b"/>");
        } else {
            self.out.extend_from_slice(b"</");
            self.out.extend_from_slice(f.name.as_bytes());
            self.out.push(b'>');
        }
        Ok(())
    }

    /// Release the output buffer after checking document completeness.
    /// # Errors
    /// Requires one closed root.
    pub fn finish(self) -> Result<(), Error> {
        if self.root && self.stack.is_empty() {
            Ok(())
        } else {
            Err(self.error(K::Incomplete))
        }
    }
}
