//! `QName` values resolve in the scope of the element carrying the scalar.
use crate::{
    DecodeError, ElementReader, ElementWriter, EncodeError as E, Name, ValueError as V,
    ValueWriter, XML, XMLNS, XmlDecode, XmlDecodeValue, XmlEncode, XmlEncodeValue, ncname, space,
};
#[cfg(not(target_has_atomic = "ptr"))]
pub(crate) use alloc::rc::Rc as Shared;
#[cfg(target_has_atomic = "ptr")]
pub(crate) use alloc::sync::Arc as Shared;
use alloc::{borrow::Cow, string::String, vec::Vec};
use core::cell::RefCell;

/// An owned expanded name for `QName`-valued text or attributes.
/// Equality and hashing ignore lexical prefix spelling.
///
/// ```
/// use xml::{Name, QName};
/// let code = QName::new("urn:soap", "Receiver")?;
/// assert_eq!(code.name(), Name::new("urn:soap", "Receiver"));
/// # Ok::<(), xml::ValueError>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct QName {
    /// Shared across scalar references to one declaration.
    uri: Shared<str>,

    /// Validated local part.
    local: String,
}
impl QName {
    /// Construct a value from its namespace URI and local part.
    /// # Errors
    /// Rejects invalid `NCNames`, namespace characters and the declaration namespace.
    pub fn new(namespace: &str, local: &str) -> Result<Self, V> {
        validate(Name::new(namespace, local))?;
        Ok(Self {
            uri: namespace.into(),
            local: local.into(),
        })
    }
    /// Borrow the expanded name without allocating.
    #[must_use]
    pub fn name(&self) -> Name<'_> {
        Name::new(&self.uri, &self.local)
    }
}

pub(crate) fn validate(Name { namespace, local }: Name<'_>) -> Result<(), V> {
    if !ncname(local) || namespace == XMLNS || crate::invalid_character(namespace).is_some() {
        return Err(V::Invalid);
    }
    Ok(())
}
impl TryFrom<Name<'_>> for QName {
    type Error = V;
    fn try_from(n: Name<'_>) -> Result<Self, V> {
        Self::new(n.namespace, n.local)
    }
}

/// Lazily convert only declarations actually referenced by scalar values.
pub(crate) type Cache = RefCell<Vec<Option<Shared<str>>>>;

/// Namespace context valid during conversion of an element's scalar values.
#[derive(Clone, Copy)]
pub struct ValueScope<'a> {
    /// Active declarations, including those on the owner.
    pub(crate) bindings: &'a [(&'a str, crate::reader::Uri<'a>)],

    /// URI storage indexed by declaration stack position.
    pub(crate) cache: &'a Cache,
}
impl<'a> ValueScope<'a> {
    /// Resolve normalized `QName` text, including the effective default namespace.
    /// # Errors
    /// Rejects malformed names, reserved prefixes and undeclared prefixes.
    pub fn resolve_qname(self, text: &str) -> Result<QName, V> {
        Ok(self.resolve(text)?.into_owned())
    }

    pub(crate) fn resolve(self, text: &'a str) -> Result<Resolved<'a>, V> {
        let (prefix, local) =
            crate::reader::parts(text.trim_matches(space)).map_err(|_| V::Invalid)?;
        let (namespace, index) = match prefix {
            "xmlns" => return Err(V::Invalid),
            "xml" => (XML, None),
            _ => match self.bindings.iter().rposition(|(p, _)| *p == prefix) {
                Some(i) => (self.bindings[i].1.as_ref(), Some(i)),
                None if prefix.is_empty() => ("", None),
                None => return Err(V::UnboundPrefix),
            },
        };
        Ok(Resolved {
            name: Name::new(namespace, local),
            index,
            cache: self.cache,
        })
    }
}

/// A discriminator borrows both parts until a fallback retains the value.
#[doc(hidden)]
pub struct Resolved<'a> {
    /// Expanded name in the owning start tag.
    name: Name<'a>,

    /// Declaration slot, absent for implicit bindings.
    index: Option<usize>,

    /// Shared URI storage for retained values.
    cache: &'a Cache,
}

impl Resolved<'_> {
    #[must_use]
    pub fn name(&self) -> Name<'_> {
        self.name
    }

    #[must_use]
    pub fn into_owned(self) -> QName {
        let uri = if let Some(index) = self.index {
            let mut cache = self.cache.borrow_mut();
            if cache.len() <= index {
                cache.resize(index + 1, None);
            }
            cache[index]
                .get_or_insert_with(|| Shared::from(self.name.namespace))
                .clone()
        } else {
            Shared::from(self.name.namespace)
        };
        QName {
            uri,
            local: self.name.local.into(),
        }
    }
}
impl XmlDecodeValue<'_> for QName {
    fn decode_value(_: Cow<'_, str>) -> Result<Self, V> {
        Err(V::MissingNamespaceContext)
    }
    fn decode_value_in(text: Cow<'_, str>, scope: ValueScope<'_>) -> Result<Self, V> {
        scope.resolve_qname(&text)
    }
    fn preserved_qname(&self) -> Option<&QName> {
        Some(self)
    }
}
impl XmlEncodeValue for QName {
    fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), E> {
        out.resolved(self)
    }
}
impl<'de> XmlDecode<'de> for QName {
    fn xml_decode(e: &mut ElementReader<'de, '_>) -> Result<Self, DecodeError> {
        e.text()
    }
}
impl XmlEncode for QName {
    fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), E> {
        e.text(self)
    }
}

/// Namespace declarations waiting for a successful scalar write.
pub(crate) type Declarations = Vec<(String, String)>;

/// Effective bindings and new declarations for one staged scalar or list.
#[derive(Default)]
pub(crate) struct Plan {
    /// Prefix to URI, after shadowing.
    pub active: alloc::collections::BTreeMap<String, String>,

    /// Additional declarations in first-use order.
    pub pending: Declarations,

    /// Whether declarations can still be added.
    pub open: bool,

    /// Repeated list tokens usually reference one shared declaration.
    recent: Option<(Shared<str>, String)>,

    /// Next candidate for a generated prefix.
    next: usize,
}
/// Generated attribute names are a number preceded by a and possibly suffixed with underscores.
pub(crate) fn attribute_prefix(p: &str) -> bool {
    p.strip_prefix('a').is_some_and(|s| {
        let n = s.trim_end_matches('_');
        !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
    })
}
impl Plan {
    /// These assignments come from a validated, restored start tag.
    pub(crate) fn restore(&mut self, mut attrs: &str) {
        while !attrs.trim_start_matches(space).is_empty() {
            attrs = attrs.trim_start_matches(space);
            let (name, raw) = crate::reader::assignment(&mut attrs).expect("validated assignment");
            let prefix = if name == "xmlns" {
                ""
            } else if let Some(p) = name.strip_prefix("xmlns:") {
                p
            } else {
                continue;
            };
            let uri = crate::value::decode(raw, true).expect("validated namespace");
            self.active.insert(prefix.into(), uri.into_owned());
        }
    }

    fn prefix(&mut self, options: &crate::Encoder, uri: &Shared<str>) -> Result<&str, E> {
        if !self
            .recent
            .as_ref()
            .is_some_and(|(last, _)| Shared::ptr_eq(last, uri))
        {
            let p = self.choose(options, uri)?;
            self.recent = Some((uri.clone(), p));
        }
        Ok(&self.recent.as_ref().unwrap().1)
    }

    pub(crate) fn choose(&mut self, options: &crate::Encoder, uri: &str) -> Result<String, E> {
        if uri.is_empty() {
            if self.active.get("").is_some_and(|v| !v.is_empty()) {
                return Err(E::NamespaceConflict);
            }
            return Ok(String::new());
        }
        if uri == XML {
            return Ok("xml".into());
        }
        let preferred = options
            .prefixes
            .iter()
            .find(|p| p.uri == uri)
            .map(|p| p.name.as_str());
        if let Some(p) = preferred {
            match self.active.get(p) {
                Some(v) if v == uri => return Ok(p.into()),
                None if self.open => return Ok(self.declare(p.into(), uri)),
                _ => (),
            }
        }
        if let Some((p, _)) = self.active.iter().find(|(p, v)| !p.is_empty() && *v == uri) {
            return Ok(p.clone());
        }
        if !self.open {
            return Err(E::NamespaceConflict);
        }
        loop {
            let p = if self.next == 0 {
                "q".into()
            } else {
                alloc::format!("q{}", self.next)
            };
            self.next += 1;
            if !self.active.contains_key(&p) && !options.prefixes.iter().any(|b| b.name == p) {
                return Ok(self.declare(p, uri));
            }
        }
    }
    fn declare(&mut self, p: String, uri: &str) -> String {
        self.active.insert(p.clone(), uri.into());
        self.pending.push((p.clone(), uri.into()));
        p
    }
}

/// Prefix insertion points within one logical scalar. No writer borrow escapes.
#[derive(Default)]
pub(crate) struct Tokens(Vec<(usize, Shared<str>)>);
impl Tokens {
    pub(crate) fn add(&mut self, offset: usize, value: &QName) {
        self.0.push((offset, value.uri.clone()));
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(crate) fn expand(
        &mut self,
        writer: &dyn crate::encode::Contents,
        plan: &mut Option<Plan>,
        text: &mut String,
    ) -> Result<(), E> {
        let plan = plan.get_or_insert_with(|| writer.namespaces());
        if let [(at, uri)] = self.0.as_slice() {
            let prefix = plan.prefix(writer.options(), uri)?;
            if !prefix.is_empty() {
                text.insert(*at, ':');
                text.insert_str(*at, prefix);
            }
            self.0.clear();
            return Ok(());
        }
        let mut result = String::with_capacity(text.len());
        let mut start = 0;
        for (at, uri) in self.0.drain(..) {
            result.push_str(&text[start..at]);
            let prefix = plan.prefix(writer.options(), &uri)?;
            if !prefix.is_empty() {
                result.push_str(prefix);
                result.push(':');
            }
            start = at;
        }
        result.push_str(&text[start..]);
        *text = result;
        Ok(())
    }
}
