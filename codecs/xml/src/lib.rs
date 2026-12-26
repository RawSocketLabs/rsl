//! Namespace-aware XML 1.0 for complete documents and bounded UTF-8 streams.
//! Use [`Document`] for indexed lookup, [`Reader`] for pull parsing or [`XmlDecode`]
//! and [`XmlEncode`] for typed messages. [`Decoder`] controls retention and limits.
//! [`Encoder`] configures output spelling and formatting.
//! DTDs and external entities are unsupported.
//!
#![cfg_attr(feature = "derive", doc = include_str!("../GUIDE.md"))]
//!
//! # Pull parsing and handwritten codecs
//! ```
//! use xml::{Event, Name, Reader, Writer};
//! let mut bytes = Vec::new();
//! let mut writer = Writer::new(&mut bytes);
//! writer.start(("urn:device", "Device"))?;
//! writer.attribute("id", "42")?;
//! writer.text("A & B")?;
//! writer.end()?;
//! writer.finish()?;
//! let mut reader = Reader::new(&bytes);
//! let Some(Event::Start(device)) = reader.next_event()? else { panic!() };
//! assert_eq!(device.name(), Name::new("urn:device", "Device"));
//! assert_eq!(device.attribute("id"), Some("42"));
//! while reader.next_event()?.is_some() {}
//! # Ok::<(), xml::Error>(())
//! ```
//!
//! Handwritten codecs choose the root name separately from its contents.
//!
//! ```
//! use xml::{DecodeError, ElementReader, ElementWriter, EncodeError, Match, Name,
//!           XmlDecode, XmlElement, XmlEncode};
//!
//! struct Channel(u16);
//!
//! impl XmlElement for Channel {
//!     fn element_name(&self) -> Name<'_> { "Channel".into() }
//!     fn match_name(name: Name<'_>) -> Match {
//!         if name == "Channel".into() { Match::Exact } else { Match::None }
//!     }
//! }
//! impl XmlEncode for Channel {
//!     fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
//!         e.text(&self.0)
//!     }
//! }
//! impl<'de> XmlDecode<'de> for Channel {
//!     fn xml_decode(e: &mut ElementReader<'de, '_>) -> Result<Self, DecodeError> {
//!         Ok(Self(e.text()?))
//!     }
//! }
//! let channel = Channel::decode_exact(b"<Channel>42</Channel>")?;
//! assert_eq!(channel.to_xml()?, "<Channel>42</Channel>");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
#![no_std]
#![forbid(unsafe_code)]
extern crate alloc;
#[cfg(feature = "std")]
extern crate std;
#[cfg(feature = "tokio")]
mod asynchronous;
#[cfg(feature = "std")]
mod blocking;
#[cfg(feature = "tokio")]
pub use asynchronous::{from_async_reader, to_async_writer};
#[cfg(feature = "std")]
pub use blocking::{ReadError, WriteError, from_reader, to_writer};
mod capture;
mod codec;
mod policy;
mod replay;
pub use capture::{Decoded, Extension, ExtensionKind, Extensions, PathStep};
pub use policy::{Decoder, DecoderBuilder, ExtensionPolicy, Fidelity, TypedDecoder};
#[cfg(feature = "derive")]
mod collection;
mod decode;
mod document;
mod lexical;
pub use document::{Document, NodeRef};
pub use lexical::{Nullable, Preserved, RawText, XSI};
mod encode;
mod encoder;
pub use encoder::Encoder;
#[cfg(feature = "derive")]
mod flatten;
mod raw;
pub use raw::RawElement;
mod qname;
pub use qname::{QName, ValueScope};
mod reader;
pub use reader::records::{RecordStream, RecordStreamBuilder, RecordSummary};
#[cfg(feature = "derive")]
mod boolean;
#[cfg(feature = "derive")]
pub use boolean::Boolean;
mod scalar;
mod stream;
pub use stream::{ReceiveBuffer, Stream, decode_prefix};
mod value;
mod writer;

pub use codec::{DecodeError, EncodeError, Match, XmlElement};
pub use decode::{ElementReader, LocatedError, XmlDecode, from_slice, from_str};
pub use encode::{ElementWriter, XmlEncode, to_vec};
pub use reader::{Attribute, Element, Event, Limits, Reader, Tag};
pub use scalar::{ValueError, ValueWriter, XmlDecodeValue, XmlEncodeValue};
pub use writer::Writer;
pub use writer::records::{RecordEncoder, RecordEncoderBuilder};

const XML: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS: &str = "http://www.w3.org/2000/xmlns/";

/// An expanded name, independent of the chosen prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Name<'a> {
    /// Empty for unqualified names.
    pub namespace: &'a str,

    /// Local part without a prefix.
    pub local: &'a str,
}
impl<'a> Name<'a> {
    /// Construct a view. The writer validates names on use.
    #[must_use]
    pub const fn new(namespace: &'a str, local: &'a str) -> Self {
        Self { namespace, local }
    }
}
impl<'a> From<&'a str> for Name<'a> {
    fn from(local: &'a str) -> Self {
        Self::new("", local)
    }
}
impl<'a> From<(&'a str, &'a str)> for Name<'a> {
    fn from((ns, local): (&'a str, &'a str)) -> Self {
        Self::new(ns, local)
    }
}

/// Reason an XML operation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// Invalid UTF-8 or XML character.
    Character,

    /// Malformed markup or document structure.
    Syntax,

    /// Input ended inside a document.
    Incomplete,

    /// Invalid qualified name.
    Name,

    /// Unbound prefix or illegal namespace binding.
    Namespace,

    /// Repeated attribute or namespace declaration.
    Duplicate,

    /// Invalid or unsupported entity reference.
    Reference,

    /// End tag differs from the open tag.
    Mismatch,

    /// Unsupported declaration or DTD.
    Unsupported,

    /// Reader budget exhausted.
    Limit,

    /// Writer operation out of order.
    State,
}

/// Error at an input byte or output position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error {
    /// Failure category.
    pub kind: ErrorKind,

    /// Zero-based byte offset of the failing operation or token.
    pub offset: usize,
}
impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "XML {:?} at byte {}", self.kind, self.offset)
    }
}
impl core::error::Error for Error {}

fn space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}
fn character(c: char) -> bool {
    matches!(c,'\t'|'\n'|'\r'|' '..='\u{d7ff}'|'\u{e000}'..='\u{fffd}'|'\u{10000}'..='\u{10ffff}')
}

/// Bound unnecessary scanning after a match while allowing vectorization.
const SCAN_BLOCK: usize = 256;

/// Reduce short blocks without early exits so the compiler can vectorize
/// clean input. Stop at the first block containing a special byte.
fn any_byte(bytes: &[u8], predicate: impl Fn(u8) -> bool) -> bool {
    bytes.chunks(SCAN_BLOCK).any(|block| {
        block
            .iter()
            .fold(0u8, |mask, &b| mask | u8::from(predicate(b)))
            != 0
    })
}

/// UTF-8 excludes surrogates. The only forbidden non-ASCII scalars,
/// U+FFFE and U+FFFF, both start with EF. Reduce whole blocks so the
/// compiler can vectorize the common case without losing error offsets.
fn invalid_character(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    for (index, block) in bytes.chunks(SCAN_BLOCK).enumerate() {
        // Most blocks contain no controls. Check XML whitespace exceptions
        // in bulk before falling back to precise error offsets.
        if !any_byte(block, |b| b < 32 || b == 0xef)
            || !any_byte(block, |b| matches!(b,0..=8|11|12|14..=31|0xef))
        {
            continue;
        }
        for (position, &b) in block.iter().enumerate() {
            let offset = index * SCAN_BLOCK + position;
            // Read from the whole string for a scalar spanning two blocks.
            if matches!(b,0..=8|11|12|14..=31)
                || (b == 0xef && matches!(bytes[offset + 1..], [0xbf, 0xbe | 0xbf, ..]))
            {
                return Some(offset);
            }
        }
    }
    None
}

// XML 1.0 productions 4 and 4a, excluding the QName separator.
fn initial(c: char) -> bool {
    matches!(c,'_'|'a'..='z'|'A'..='Z')
        || matches!(u32::from(c),
0xc0..=0xd6|0xd8..=0xf6|0xf8..=0x2ff|0x370..=0x37d|0x37f..=0x1fff|
0x200c..=0x200d|0x2070..=0x218f|0x2c00..=0x2fef|0x3001..=0xd7ff|
0xf900..=0xfdcf|0xfdf0..=0xfffd|0x10000..=0xeffff)
}
fn ncname(s: &str) -> bool {
    if let [b'a'..=b'z' | b'A'..=b'Z' | b'_', rest @ ..] = s.as_bytes()
        && rest
            .iter()
            .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
    {
        return true;
    }
    unicode_ncname(s)
}

fn unicode_ncname(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(initial) && chars.all(|c| {
        initial(c)
            || matches!(c,'-'|'.'|'0'..='9'|'\u{b7}'|'\u{300}'..='\u{36f}'|'\u{203f}'..='\u{2040}')
    })
}

mod mapping;
pub use mapping::{BuilderError, Case, Config};
#[cfg(feature = "derive")]
/// Generate typed XML codecs. Named structs also get a required-field builder unless
/// `no_builder` is set. Use `read_only` or `write_only` on a type or field to select
/// one direction. A skipped input field uses `default = expr` or its Rust default.
/// Skipped names are excluded from preserved extensions. Exact replay still
/// includes the original bytes. Use a named mapping when skipping a field.
///
/// ```compile_fail
/// #[xml::xml] struct Token;
/// #[xml::xml] struct Secret { #[xml(skip, element)] token: Option<Token> }
/// ```
///
/// ```compile_fail
/// #[xml::xml] #[derive(Default)] struct Fields { key: String }
/// #[xml::xml] struct Secret { #[xml(skip, flatten)] fields: Fields }
/// ```
///
/// ```
/// use xml::{Case, xml};
///
/// #[xml(ns = "urn:device", rename_all = Case::Pascal)]
/// struct Device<'a> {
///     #[xml(attribute)]
///     id: u32,
///     serial_number: &'a str,
///     #[xml(name = "Channel")]
///     channels: Vec<u16>,
/// }
///
/// let device = Device::builder().id(42).serial_number("rx").build()?;
/// let bytes = device.to_bytes()?;
/// assert_eq!(Device::decode_exact(&bytes)?.serial_number, "rx");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// `from` generates conversions for single-field structs and enum variants
/// with a unique input type. Repeated input types still use explicit variants.
///
/// ```
/// use xml::{Case, Decoder, Document, xml};
/// const SOAP: &str = "http://www.w3.org/2003/05/soap-envelope";
/// #[xml(from, ns = "urn:radio")]
/// #[derive(Debug, PartialEq)]
/// enum Command { Reboot, SetChannel(u16) }
/// #[xml(from, ns = SOAP, rename_all = Case::Pascal)]
/// struct Envelope<T> {
///     #[xml(wrapped)]
///     body: T,
/// }
/// let command: Command = 42_u16.into();
/// let request: Envelope<_> = command.into();
/// let bytes = request.to_bytes()?;
/// let doc = Document::parse(&bytes)?;
/// let body = doc.root().child((SOAP, "Body"))?;
/// assert_eq!(body.child(("urn:radio", "SetChannel"))?.text()?, "42");
/// let mut stream = Decoder::default().stream();
/// for chunk in bytes.chunks(5) { stream.receive(chunk)?; }
/// let message = stream.next_owned::<Envelope<Command>>()?.unwrap();
/// assert_eq!(message.body, Command::SetChannel(42));
/// stream.finish()?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// A borrowed result keeps the stream buffer borrowed until its last use.
///
/// ```compile_fail
/// #[xml::xml]
/// struct Label<'a>(&'a str);
/// let mut stream = xml::Decoder::default().stream();
/// let label = stream.next_borrowed::<Label>().unwrap().unwrap();
/// stream.receive(b"<Label/>").unwrap();
/// println!("{}", label.0);
/// ```
///
/// ```compile_fail
/// #[xml::xml]
/// struct Label<'a>(&'a str);
/// let mut stream = xml::Decoder::default().stream();
/// let _ = stream.next_owned::<Label<'static>>();
/// ```
///
/// `Option<Nullable<T>>` distinguishes absence, explicit XML Schema nil and
/// a present value. [`RawText`] and [`Preserved`] retain source spelling on child
/// elements. Use `cdata` on a text or scalar child field for CDATA output.
/// A scalar field with `with = module` calls `module::encode(&T)` for logical
/// text and `module::decode(Cow<'de, str>)` to parse it. The functions return
/// results with [`EncodeError`] and [`ValueError`] respectively.
///
/// ```compile_fail
/// #[xml::xml]
/// struct Invalid { #[xml(attribute, cdata)] value: String }
/// ```
///
/// Plain children use the field name. Use `element` for the nested type's identity or
/// `wrapped` for a named container around it. Choice enums use variant names.
/// `#[xr(name = "Input")]` and `#[xw(name = "Output")]` override field names by direction.
/// Unknown attributes and children default to `ExtensionPolicy::Ignore`.
/// Duplicate singletons and invalid known fields always fail. Use
/// `unknown_attributes` or `unknown_elements` to override one channel.
/// A shared flattened tag combines its strongest requirements (Deny before
/// Preserve before Ignore, Exact before Preserved before Semantic).
/// Nested tags inherit unset options. Explicit decoder overrides win everywhere.
///
/// ```
/// use xml::{xml, ExtensionPolicy, Fidelity};
/// #[xml(extensions = ExtensionPolicy::Preserve, fidelity = Fidelity::Preserved)]
/// struct Reply {
///     id: u32,
/// }
/// let input = b"<Reply vendor='rx'><id>007</id><extra/></Reply>";
/// let reply = Reply::capture_exact(input)?;
/// assert_eq!(reply.id, 7);
/// assert_eq!(reply.extensions().len(), 2);
/// assert_eq!(reply.to_bytes()?, input);
/// let exact = Reply::decoder().fidelity(Fidelity::Exact).capture_exact(input)?;
/// assert_eq!(exact.as_bytes()?, input);
/// let value = Reply::decoder().extensions(ExtensionPolicy::Ignore)
///     .fidelity(Fidelity::Semantic).decode_exact(input)?;
/// assert_eq!(value.to_xml()?, "<Reply><id>7</id></Reply>");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// Plain `decode_exact` rejects metadata requirements even if no extension
/// occurs. `capture_exact` always consumes the entire input. Only exact
/// fidelity retains the entire document for byte replay, including ignored
/// content. `into_inner()` drops all metadata. Preserved fidelity keeps modeled
/// spelling and order but may change formatting. Repeated elements are matched
/// by expanded name and occurrence, so custom encoders must keep their order.
/// A retained owner that cannot be matched causes an encoding error.
///
/// `flatten` shares the containing element with a required named record. Its
/// attributes are emitted before any children, even when the record is last.
/// Nested fields retain their own namespaces, spelling and cardinality. Siblings
/// can interleave on input. Competing names at the same rank are ambiguous.
/// Use `element` or `wrapped` for a choice, optional group or repeated records.
///
/// ```
/// use xml::xml;
/// #[xml]
/// struct Meta {
///     #[xml(attribute)]
///     id: u32,
///     label: String,
/// }
/// #[xml]
/// struct Request {
///     action: String,
///     #[xml(flatten)]
///     meta: Meta,
/// }
/// let input = br#"<Request id="7"><label>rx</label><action>start</action></Request>"#;
/// let request = Request::decode_exact(input)?;
/// assert_eq!(request.meta.id, 7);
/// assert_eq!(request.to_xml()?, r#"<Request id="7"><action>start</action><label>rx</label></Request>"#);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// ```compile_fail
/// #[xml::xml]
/// struct Invalid { #[xml(flatten, name = "Wrapper")] data: u8 }
/// ```
///
/// ```compile_fail
/// #[xml::xml]
/// struct Invalid { #[xml(flatten)] rows: Vec<u8> }
/// ```
///
/// **Enum discriminators.** Element choices use each variant's expanded name.
/// Use `text` for scalar values in attributes, lists, text or named children.
/// Use `tag = "type", attribute` for a shared element with a required selector.
/// An unqualified selector stays unqualified under a default namespace. A
/// namespace and local name pair selects a qualified attribute.
///
/// ```
/// use xml::{xml, RawElement};
/// #[xml(text)]
/// enum Mode {
///     #[xml(name = "on-air")]
///     Active,
///     #[xml(other)]
///     Other(String),
/// }
/// #[xml(tag = "type", attribute)]
/// enum Request {
///     Ping,
///     Set { mode: Mode },
///     #[xml(other)]
///     Other(String),
/// }
/// #[xml]
/// enum Operation {
///     Reboot,
///     #[xml(other)]
///     Vendor(RawElement),
/// }
/// let r = Request::Set { mode: Mode::Active };
/// assert_eq!(r.to_xml()?, r#"<Request type="Set"><mode>on-air</mode></Request>"#);
/// let op = Operation::decode_exact(b"<Vendor><Setting/></Vendor>")?;
/// assert_eq!(op.to_xml()?, "<Vendor><Setting/></Vendor>");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// Use `xsi_type` to resolve the schema instance `type` attribute as a `QName`.
/// Variant names inherit the enum namespace. Use `ns = ""` for a type with
/// no namespace. An unprefixed input value uses the in-scope default namespace.
/// A `QName` fallback retains the expanded type name across prefix changes.
///
/// ```
/// use xml::{xml, QName};
/// #[xml(xsi_type)]
/// enum Payload {
///     #[xml(ns = "urn:devices")]
///     Camera(u16),
///     #[xml(other)]
///     Unknown(QName),
/// }
/// let wire = br#"<Payload xmlns:i="http://www.w3.org/2001/XMLSchema-instance"
///     xmlns:d="urn:devices" i:type="d:Camera">42</Payload>"#;
/// let payload = Payload::decode_exact(wire)?;
/// assert!(matches!(payload, Payload::Camera(42)));
/// # Ok::<(), xml::DecodeError>(())
/// ```
///
/// ```compile_fail
/// #[xml::xml(xsi_type, tag = "kind")]
/// enum Invalid { Ping }
/// ```
///
/// ```compile_fail
/// #[xml::xml(xsi_type)]
/// enum Invalid { Ping, #[xml(other)] Other(String) }
/// ```
///
/// A single `other` variant accepts unmatched discriminators. Exact matches
/// always win. Missing selectors and invalid known payloads still fail.
/// A unit fallback loses the unknown name and writes its own variant name.
/// A string fallback retains the scalar or selector only. For tagged choices
/// unmatched children and attributes follow extension policy, and unmodeled
/// text is discarded. Use exact capture to replay the entire original input.
/// A raw element fallback retains the validated subtree with inherited bindings.
/// Detached declarations count toward the attribute limit and their aggregate
/// copying budget is the configured document byte limit.
///
/// ```compile_fail
/// #[xml::xml(text)]
/// enum Invalid { Payload(u8) }
/// ```
///
/// ```compile_fail
/// #[xml::xml]
/// enum Invalid { #[xml(other)] A, #[xml(other)] B }
/// ```
///
/// ```compile_fail
/// #[xml::xml(text, tag = "kind", attribute)]
/// enum Invalid { Ping }
/// ```
///
/// Vectors repeat the field by default. Arrays enforce an exact item count.
/// Use `list` for XML whitespace, `list(separator = ",")` for a literal separator,
/// or `base64` and `hex` for bytes. Empty lexical values mean empty collections.
/// Empty or delimiter-containing list items are rejected. `min`, `max` and `len`
/// constrain the total item count. `chunk_size` permits a short final group.
/// `chunks` balances nonempty groups, assigning the remainder to earlier groups.
///
/// ```
/// use xml::xml;
/// #[xml]
/// struct Sample {
///     #[xml(attribute, list(separator = ","))]
///     ports: Vec<u16>,
///     #[xml(name = "Block", list, chunk_size = 2)]
///     samples: Vec<i16>,
///     #[xml(base64)]
///     data: Vec<u8>,
/// }
/// let sample = Sample { ports: vec![80, 443], samples: vec![1, 2, 3], data: vec![255] };
/// assert_eq!(sample.to_xml()?, r#"<Sample ports="80,443"><Block>1 2</Block><Block>3</Block><data>/w==</data></Sample>"#);
/// # Ok::<(), xml::EncodeError>(())
/// ```
///
/// ```compile_fail
/// #[xml::xml]
/// struct Invalid { #[xml(list, chunks = 2, chunk_size = 3)] data: Vec<u8> }
/// ```
///
/// ```compile_fail
/// #[xml::xml]
/// struct Invalid { #[xml(list, chunk_size = 0)] data: Vec<u8> }
/// ```
///
/// ```compile_fail
/// #[xml::xml]
/// struct Invalid { #[xml(base64, hex)] data: Vec<u8> }
/// ```
///
/// ```compile_fail
/// #[xml::xml(read_only, write_only)]
/// struct Conflict;
/// ```
///
/// ```compile_fail
/// #[xml::xml]
/// struct Mixed {
///     #[xml(text)]
///     value: String,
///     other: u8,
/// }
/// ```
///
/// ```compile_fail
/// #[xml::xml(read_only)]
/// struct Reply;
/// let bytes = Reply.to_bytes();
/// ```
pub use xml_macros::xml;

#[doc(hidden)]
pub mod __private {
    #[cfg(feature = "derive")]
    pub use crate::collection::*;
    pub use crate::encode::CData;
    #[cfg(feature = "derive")]
    pub use crate::flatten::*;
    use crate::{ElementWriter, EncodeError, Match, Name, XmlElement, XmlEncode};
    pub use alloc::{borrow::Cow, string::String, vec::Vec};

    /// Compare the local part before the often shared namespace. Inline so a
    /// literal field name and empty namespace become fixed-size comparisons.
    #[must_use]
    #[inline]
    pub fn named(actual: Name<'_>, expected: Name<'_>) -> Match {
        if actual.local != expected.local {
            return Match::None;
        }
        let same_namespace = if expected.namespace.is_empty() {
            actual.namespace.is_empty()
        } else {
            actual.namespace == expected.namespace
        };
        if same_namespace {
            Match::Exact
        } else {
            Match::None
        }
    }

    /// Content adapter for a field-named wrapper around self-named values.
    pub struct Wrapped<'a, T>(pub &'a [T]);
    impl<T: XmlElement + XmlEncode> XmlEncode for Wrapped<'_, T> {
        fn xml_encode(&self, e: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
            for value in self.0 {
                e.child(value)?;
            }
            Ok(())
        }
    }
}
