# XML public API design

Implementation review · UTF-8 XML 1.0 · Rust 1.85 · `no_std` + `alloc`

```rust
let request: Envelope<_> = Command::SetChannel(42).into();
let bytes = request.to_bytes()?;
let received = Envelope::<Command>::decode_exact(&bytes)?;
assert_eq!(received.body, Command::SetChannel(42));
```

A protocol author defines a message once. The same definition works as a document root, a named field or an operation inside a generic envelope. The XML runtime owns names, text, structure and storage. A separate SOAP crate owns envelope rules, faults, headers and HTTP binding. Service crates own operations and response types.

## Review guide

- Run `cargo run -p xml --example soap_request` to [encode ONVIF operations](examples/soap_request.rs) and `cargo run -p xml --example soap_response` to [inspect a response](examples/soap_response.rs) by expanded name.
- [Interoperability fixtures](tests/interoperability.rs) exercise SOAP faults, ONVIF transport splits, Atom, WebDAV, WordprocessingML, SVG, RSS and database exports. The fixtures are illustrative XML messages. They do not validate application schemas.

- [End-to-end tests](tests/stream.rs) exercise the same message through conversion, typed decoding, document navigation and incremental input. The framing tests split a SOAP envelope at every byte and feed it one byte at a time.
- [Field tests](tests/values.rs) cover explicit nil, empty values, original spelling, custom scalar codecs and CDATA. [Collection tests](tests/collections.rs) and [flatten tests](tests/flatten.rs) cover representation rules.
- [Choice tests](tests/choice.rs) cover enum dispatch, including raw vendor commands. [Policy tests](tests/policy.rs) cover unknown attributes and subtrees, immutable replay, namespace restoration and runtime overrides.
- [Crate documentation](src/lib.rs) includes executable examples and rejected declarations. Run `cargo test -p xml -p xml-macros` from the workspace. The default `derive` feature enables the macro. Handwritten codecs and document access also work without it.

## One message at three levels

### Typed operation

```rust
use xml::{Case, Config, xml};

const SOAP: &str = "http://www.w3.org/2003/05/soap-envelope";
const DEVICE: &str = "urn:example:device";
const SERVICE: Config = Config::new()
    .namespace(DEVICE)
    .rename_all(Case::Pascal);

#[xml(from, config = SERVICE)]
#[derive(Debug, PartialEq)]
enum Command {
    GetDeviceInformation,
    Reboot,
    SetChannel(u16),
    SetDeviceName { name: String },
}

// Minimal body-only example. The SOAP implementation also handles headers.
#[xml(from, ns = SOAP, rename_all = Case::Pascal)]
struct Envelope<T> {
    #[xml(wrapped)]
    body: T,
}

let command: Command = 42_u16.into();
let request: Envelope<_> = command.into();
```

One possible encoding of the opening example is

```xml
<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"
            xmlns:d="urn:example:device">
  <s:Body><d:SetChannel>42</d:SetChannel></s:Body>
</s:Envelope>
```

A unit struct such as `struct Reboot;` emits an empty element. A newtype such as `struct SetChannel(u16);` emits scalar text. A named struct emits its mapped fields. Choice enums apply the same rules to the active variant. An independent operation type can carry an associated response type in SOAP. An enum dispatcher can return a response enum.

### Document access

```rust
let doc = xml::Document::parse(&bytes)?;
let body = doc.root().child((SOAP, "Body"))?;
let channel = body.child((DEVICE, "SetChannel"))?.text()?;
assert_eq!(channel, "42");
```

`child` and `attribute` require a match. `find_child` and `find_attribute` return the first match if present. `children_named` iterates matches in wire order. A bare name requires no namespace. A tuple or `Name` supplies an expanded name. Local-name-only lookup must be explicit.

For EasyConnect's Resource document, `root.child("Rcs")?.children_named("Rc")` finds the repeated entries. `root.find_child("Other").and_then(|e| e.find_attribute("allocateVip"))` permits either part to be absent. Any recovery from malformed vendor input belongs in that adapter.

### Event access

```rust
let mut reader = xml::Reader::new(&bytes);
while let Some(event) = reader.next_event()? {
    if let xml::Event::Start(element) = event {
        if element.name() == xml::Name::new(DEVICE, "SetChannel") {
            // Inspect this element without constructing a Command.
            inspect(element);
        }
    }
}
```

This example observes matching starts anywhere. Typed decoding also checks the parent path. The reader exposes ends, text, CDATA, comments, declarations and processing instructions. The writer provides `start`, `attribute`, `element` and `end`. Typed decoding can consume events directly without building a document tree.

### Forwarding values that contain prefixes

In a SOAP fault, the text in `<env:Value>env:Receiver</env:Value>` is a QName by
SOAP convention. A Rust `String` retains the spelling `env:Receiver`. The XML
encoder chooses element prefixes independently and cannot infer a binding
from arbitrary text. The same applies to values such as `xsi:type="d:Camera"`.

Use `Fidelity::Exact` to forward the original message unchanged. When generating
a new fault with a known SOAP code, pair the spelling with
`Encoder::new().root_prefix(SOAP, "env")?`. A prefix can be rebound locally,
so a protocol that interprets arbitrary QName values needs their namespace
context at the point of use.

## Mapping contract

`#[xml]` emits both directions and a builder. `read_only` emits decoding, `write_only` emits encoding and `no_builder` disables builder generation. Types retain ordinary literals and unit constructors. Builders check required fields and representation limits. Protocol-level checks belong to the enclosing protocol.

```rust
#[xml(config = SERVICE)]
struct Device<'a> {
    #[xml(attribute)]
    id: u32,

    model: alloc::borrow::Cow<'a, str>,
    serial_number: Option<String>,

    #[xml(name = "Channel", max = 16)]
    channels: Vec<u16>,

    #[xml(list(separator = ","))]
    ports: Vec<u16>,

    #[xml(ns = "")]
    note: Option<String>,

    #[xml(skip)]
    cached: bool,
}
```

### Names and composition

Match namespace URI and local name together. A prefix is an output preference. A field inherits its container's declared namespace. `ns = ""` selects an unqualified child. Attributes default to unqualified. Rust spelling is the default. `rename_all = Case::Pascal` applies to children and variants, `rename_all_attributes` controls attributes separately, and field `name` wins. The example maps `serial_number` to `SerialNumber` and leaves `id` lowercase.

| Mapping | Wire effect |
| --- | --- |
| Plain field | The field supplies the outer name. With Pascal case, `source: Endpoint` becomes `Source`. Endpoint maps the contents. |
| `element` | The value supplies its own name and namespace, including an active enum variant. |
| `wrapped` | The field names one wrapper. Inside, each value supplies its own name. Scalar collections use `item = "Channel"`. |
| `flatten` | Merge attributes and contents into the parent. Reject ambiguous mappings. |

A choice needs its discriminator. Use `element` or `wrapped` where an ordinary field name would erase it. A wrapped vector emits one wrapper for the whole sequence. An optional wrapped vector distinguishes an absent wrapper from a present empty one.

### Values and occurrences

| Declaration | Contract |
| --- | --- |
| `T`, `Option<T>`, `Vec<T>`, `[T; N]` | Exactly one, zero or one, zero or more, exactly N. Reject duplicate singletons. |
| `Nullable<T>`, `Option<Nullable<T>>` | Explicit nil or value, optionally also absent. Empty text remains distinct. |
| `list`, `list(separator = ",")` | One lexical value containing whitespace-separated or delimiter-separated items. Reject ambiguous output if an item contains the delimiter. |
| `base64`, `hex` | One encoded binary value. An ordinary `Vec<u8>` is a series of numbers. |
| `min`, `max`, `len` | Check total item count in both directions. |
| `list, chunk_size = N` | Groups of N items, with a possibly shorter final group. |
| `list, chunks = N` | Exactly N groups, distributing extra items to earlier groups. Reject fewer than N items to avoid ambiguous empty groups. |

Chunk sizes are positive and mutually exclusive. Reject incompatible directives at expansion where possible. Check expression-dependent constraints when resolving configuration. Apply limits before growing collections.

`text` maps element content, `cdata` requests CDATA output, `with` selects a custom codec. `#[xr(...)]` and `#[xw(...)]` override shared directives in one direction. Field `read_only` omits output, `write_only` omits input, `skip` omits both and `skip_if` conditionally omits output. Fields excluded from decoding use `Default` or an explicit `default` expression. Skipped child and attribute names are excluded from preserved extensions. Exact replay still includes them. Use explicit named fields for exclusions because `skip` cannot infer the names of `element` or `flatten` fields. Generate trait bounds only for directions and fields that use them.

Enums default to element choices. `#[xml(text)]` maps variant names to text. `#[xml(tag = "type", attribute)]` selects an attribute discriminator. Unknown discriminators fail unless an explicit `#[xml(other)]` variant accepts them. Ignoring unrelated extensions cannot invent an enum value. Opt-in `from` generates conversions for single-field structs and unambiguous single-field variants. Repeated identical input types have no generated conversion. Rust coherence checks aliases and generic overlaps. A conversion constructs the value. Representation constraints are checked on encoding.

A unit fallback discards the unknown discriminator and emits its own name. Use `Unknown(String)` to keep an unfamiliar text value or selector and `Unknown(RawElement)` for an owned, validated element subtree. A tagged string fallback keeps its selector, applies extension policy to child elements and attributes and discards unmodeled text. Missing selectors and failed known payloads remain errors.

`#[xml(with = hex)]` invokes `hex::encode(&T) -> Result<String, EncodeError>` and `hex::decode(Cow<'de, str>) -> Result<T, ValueError>` for scalar attributes, text and named children. The writer escapes the returned text. `#[xml(cdata)]` applies to a scalar child or a text field. CDATA output splits embedded terminators and preserves carriage returns.

## Runtime and policy

For the reply examples, `reply_bytes` contains a different operation with a vendor extension.

```xml
<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"
            xmlns:d="urn:example:device" xmlns:v="urn:vendor">
  <s:Body>
    <d:DeviceInfo v:revision="1"><d:Model>RX</d:Model><v:Mode/></d:DeviceInfo>
  </s:Body>
</s:Envelope>
```

```rust
#[xml(config = SERVICE,
      extensions = ExtensionPolicy::Preserve,
      fidelity = Fidelity::Preserved)]
struct DeviceInfo {
    model: String,
}

let captured = Envelope::<DeviceInfo>::capture_exact(reply_bytes)?;
let model = &captured.body.model;
let extensions = captured.extensions();
let value: Envelope<DeviceInfo> = captured.into_inner();
```

The domain type has no hidden fields. A single `Decoded<'input, T>` owns document metadata, dereferences immutably to T and explicitly drops metadata on `into_inner()`. Metadata records owner path including sibling occurrence, attribute or child position, expanded name and namespace context. Preserve nested extensions at their original owner. Re-encoding a detached subtree must restore needed bindings.

| Setting | Effect |
| --- | --- |
| `ExtensionPolicy::Ignore` (default) | Skip unknown content after checking syntax and limits. |
| `ExtensionPolicy::Preserve` | Retain unmatched attributes and elements in `Extensions`. Allow separate attribute and element policies. |
| `ExtensionPolicy::Deny` | Report an unknown name at its location. |
| `Fidelity::Semantic` (default) | Keep modeled values and requested extensions. |
| `Fidelity::Preserved` | Also retain lexical details of modeled content, including prefixes, spelling and order. |
| `Fidelity::Exact` | Retain the original document bytes for immutable replay through `as_bytes()`. |

Exact replay contains the original unknown bytes even under Ignore. Ignore skips the extension index. Deny still rejects the message. Semantic re-encoding uses the model. Preserved output does not promise byte identity. Arbitrary lossless edits and XML canonicalization are separate work.

```rust
let decoder = xml::Decoder::builder()
    .config(SERVICE)
    .fidelity(Fidelity::Exact)
    .extensions(ExtensionPolicy::Preserve)
    .max_depth(64)
    .build()?;
let reply = decoder.capture_exact::<Envelope<DeviceInfo>>(reply_bytes)?;
assert_eq!(reply.as_bytes()?, reply_bytes);
assert_eq!(reply.to_bytes()?, reply_bytes);
assert_eq!(xml::to_vec(&reply)?, reply_bytes);
let semantic = reply.into_inner().to_bytes()?;
```

`Decoded<T>` provides its own `encode`, `encode_into`, `encode_slice`, `to_bytes` and `to_xml` for encodable T. Calling a method through `Deref` would otherwise select T's encoder and silently lose metadata. Generic document encoders take the wrapper as their type parameter and use the same capture-aware path. `into_inner()` explicitly discards that context.

At the document boundary, Exact replays the input, Preserved applies retained spelling and order, and Semantic emits modeled values. All three honor preserved extensions. `as_bytes()` reports unavailable input unless the original bytes were retained. Reject incompatible formatting or embedding requests when exact replay is required. A complete captured document cannot be inserted verbatim as element contents.

Resolve structural settings from field, type, shared constant and crate defaults in that order. Runtime configuration takes only the policy portion of a shared constant. Explicit runtime overrides take priority across the document. Otherwise each type uses its own declared settings, inheriting unspecified policy from the parent. A nested exact requirement retains the whole input. A visited scalar raises fidelity on its owning element, including sibling attribute spelling. Scalar extension settings apply only when the type owns an element. Local extension rules stay local. Flattened records share a tag and combine requirements using Deny before Preserve before Ignore and Exact before Preserved before Semantic. Decoder overrides still win. The index budget defaults to 100,000 entries and is configurable with `max_extensions`.

- `decode_exact` always returns T and requires one complete document. Report a policy conflict if a visited type requires metadata that would be lost. Suggest `capture_exact` in that diagnostic.
- `capture_exact` always returns `Decoded`. The suffix describes input consumption. Use `Fidelity::Exact` to guarantee original bytes.
- Explicitly choose semantic fidelity and ignore extensions to discard retention requirements. Preserve denial checks unless the caller explicitly overrides them. A runtime enum never changes the Rust return type.
- `T::decoder().build()` returns a `TypedDecoder<T>`. Its `untyped_stream()` explicitly releases the type binding. `Decoder::builder()` produces reusable settings for many types. Each stream owns separate parsing state.

### Traits and storage

#### Element identity and dispatch

```rust
pub enum Match {
    Exact,
    Fallback,
    None,
}

pub trait XmlElement {
    fn element_name(&self) -> Name<'_>;
    fn match_name(name: Name<'_>) -> Match;
}
```

`element_name` returns the expanded name of the active variant or standalone struct. A raw unknown variant returns its retained name. For a plain field, the parent supplies the name instead. Match without consuming the start tag. Consider all eligible fields, including flattened fields, before committing to a decoder.

1. Select a unique Exact match, even if an earlier field offers Fallback.
2. Otherwise select a unique Fallback, such as an explicit `#[xml(other)]` variant.
3. Reject ties at the winning rank. Never retry a malformed or duplicate known field as a fallback.
4. With no match, apply extension policy to unmatched siblings. A required choice still needs a valid discriminator.

For example, a command catch-all and an authentication field may share a parent. A recognized authentication element goes to that field in either declaration order. Two catch-alls competing for an unknown element produce an ambiguity error.

#### Contents and scalar values

```rust
pub trait XmlEncode {
    fn xml_encode(&self, element: &mut ElementWriter<'_>) -> Result<(), EncodeError>;

    fn encode_document(&self, writer: &mut Writer<'_>) -> Result<(), EncodeError>
    where
        Self: XmlElement + Sized,
    {
        writer.element(self.element_name(), self)
    }
}

pub trait XmlDecode<'de>: Sized {
    fn xml_decode(element: &mut ElementReader<'de, '_>) -> Result<Self, DecodeError>;
}

pub trait XmlEncodeValue {
    fn encode_value(&self, out: &mut ValueWriter<'_>) -> Result<(), EncodeError>;
}

pub trait XmlDecodeValue<'de>: Sized {
    fn decode_value(text: Cow<'de, str>) -> Result<Self, ValueError>;
}
```

Document encoders call `encode_document` before writing any bytes. `Decoded<T>` delegates element identity to T and overrides this method for capture-aware output. Its nested `xml_encode` must reject exact replay when the parent already controls the tags.

The enclosing codec selects the name and owns the start and end tags. The content codec reads or writes attributes and child content within that boundary. The reader exposes the selected name for enum dispatch. A value codec handles one logical scalar. The writer handles XML escaping once.

Generate calls by context. A Frequency newtype can implement both content traits for a structured element and both value traits for an attribute, text field or list item. Avoid blanket implementations from scalar to element traits so downstream types can customize both independently.

Generate one `XmlDecode<'de>` implementation per decodable type. Both `decode_exact` and `capture_exact` call it. The first reader lifetime covers input bytes, the second covers temporary parser state. The reader carries namespace scope, resolved policy, limits and an optional document-wide metadata collector. Child readers share that collector and track their current path. The runtime handles retention and policy conflicts, so handwritten codecs follow the same rules as generated ones.

A borrowed `&str` requires a contiguous unchanged slice. A transformed value such as `A&amp;B` requires owned storage or `Cow<'de, str>`. `RawText` exposes source spelling and `Preserved<T>` pairs spelling with a scalar. Use `alloc::borrow::Cow` in no_std consumers.

`from_str` and `from_slice` decode documents. `decode_prefix` consumes one element and returns the remainder. `peek` leaves the cursor unchanged. Use `Stream::peek` to try a different type after a model mismatch. A failed `next_owned` or `next_borrowed` latches the error. Invalid XML remains terminal. `encode` writes to an XML writer, `encode_into` reuses storage, `encode_slice` returns bytes written or an insufficient-capacity error. `to_bytes` and `to_xml` allocate. Encoder options control declaration, indentation, prefixes, empty tags and scalar spelling. Indentation must preserve mixed text.

### Streaming and errors

```rust
let mut stream = xml::Decoder::builder().build()?.stream();
for chunk in chunks {
    stream.receive(chunk)?;
    while let Some(message) = stream.next_borrowed::<Envelope<Command>>()? {
        dispatch(message);
    }
}
stream.finish()?;
```

The stream borrows its own internal buffer. Its main entry points are shown below with bodies omitted.

```rust
pub fn receive(&mut self, chunk: &[u8]) -> Result<(), DecodeError>;

pub fn next_borrowed<'de, T>(&'de mut self) -> Result<Option<T>, DecodeError>
where
    T: XmlElement + XmlDecode<'de>;

pub fn next_owned<T>(&mut self) -> Result<Option<T>, DecodeError>
where
    T: XmlElement + for<'de> XmlDecode<'de>;

pub fn remaining(&self) -> &[u8];
pub fn finish(&mut self) -> Result<(), DecodeError>;
```

A result borrowing input prevents buffer mutation until its last use. The higher-ranked bound on `next_owned` requires T to decode from any input lifetime. It cannot retain a borrow of this buffer. Both methods return domain values and follow the retention conflict rule of `decode_exact`.

`receive` accepts the whole chunk or reports an error before exceeding the buffer limit. Keep parsing progress across splits within UTF-8, entities and closing tags. Return `Ok(None)` for insufficient input and an error for malformed input. Consume one complete element at a time and expose unread bytes through `remaining`. After draining messages, `finish` accepts a clean boundary and reports truncated input separately from an undrained complete message. A complete HTTP body can go straight to `decode_exact` or `capture_exact`.

A frame ends at the closing delimiter of the root. Bytes after it belong to the next frame, including inter-message whitespace. `finish()` accepts trailing XML whitespace. For documents with epilog comments or processing instructions, use complete-document decoding. A failed receive leaves pending bytes unchanged. A malformed message or model error latches the failure. Framing advances incrementally and the typed reader validates each complete message.

`Decoder::decode_located` and `capture_located` add a byte offset and local-name path such as `/Envelope/Body/SetChannel` to the regular error kind. Syntax failures use the parser token offset. Model errors point to the innermost failing element. Regular decoding keeps the compact, matchable `DecodeError`.

`Encoder::new().declaration(true).indent(2).prefix(SOAP, "s")?` configures document output. `expand_empty(true)` selects paired tags and `numeric_booleans(true)` emits 1 and 0. Indentation is deferred until element-only content is known. Restored fragments keep source namespace bindings and layout. Exact replay rejects nondefault formatting. Slice output uses a temporary buffer to avoid partial writes on capacity failure.

### Root namespace declarations

```rust
let encoder = xml::Encoder::new()
    .root_prefix(SOAP, "s")?
    .root_prefix(DEVICE, "d")?
    .prefix("urn:vendor", "v")?;
let request: Envelope<_> = Command::SetChannel(42).into();
let bytes = encoder.to_vec(&request)?;
```

This produces the [typed operation](#typed-operation) example without indentation.
The envelope declares `s` and `d` once. A vendor-free request omits `xmlns:v`.
A vendor element or attribute still gets the existing local declaration behavior.
This lets one encoder serve operations with different optional namespaces.

**Public contract.** [`Encoder::root_prefix`](src/encoder.rs) uses the same arguments and return type as `prefix`.
Each call selects a preferred spelling and requires its declaration on the generated
document root, even when unused. Use `prefix` alone for a preference with local
placement. Both methods share the existing validation and uniqueness checks across
all registrations. Registering the same URI or prefix twice, including an identical
pair, returns `EncodeError::InvalidValue`. There is no default namespace or derive change.

**Writing.** Emit the requested declarations in registration order before other
root declarations and attributes, including on empty and unqualified roots.
Keep this order independent of the lookup sort used above eight preferences.
Escape URIs using the existing writer. Root bindings are in scope for the root
itself and generated descendants, including namespaced attributes, until a
restored subtree introduces its own scope. Keep generated prefixes clear of all
registered names. Unqualified attributes remain unqualified. A reusable encoder
starts fresh for each document. No model prepass or second encode is needed.

**Replay.** A restored root owns its original start tag. Reject root declarations
on that path with the existing writer state error, including for raw roots and
preserved or semantic captures that restore their root. Exact replay already
rejects nondefault settings. A semantic capture that encodes its model normally
uses the generated-root rule. Keep restored descendants self-contained, including
local prefix shadowing. Writers for new fragments inside restored content must
treat root preferences as local preferences because the surrounding bindings may
differ. Preserve append rollback on failure.

**Regression coverage.** [Composition tests](tests/composition.rs) cover shared
attribute bindings, unused preferences, generated prefix collisions, escaped URIs,
the eight-to-nine lookup threshold, empty roots, encoder reuse, shadowing and
rollback. The [SOAP benchmark](benches/soap.rs) compares local and root placement
on one and 128 devices. It checks declaration counts and typed round trips,
then reports wire size and timing for each placement.

## Review checklist

1. Decode the example at every split. Change prefixes and confirm identical dispatch. Change the operation URI and expect failure.
2. Map one Endpoint under Source and Destination. Check an unqualified attribute and a child with a reset default namespace.
3. Exercise absent, empty, nil and duplicate values. Verify numeric groups, unequal final groups and one-value binary fields.
4. Capture nested vendor attributes and elements under two repeated siblings. Check location, original replay and explicit metadata removal. Confirm Ignore and Deny have distinct effects.
5. Compare borrowed plain text with escaped text. Check buffer exhaustion, trailing documents, truncation and depth limits.
6. Compile direction-only types with skipped non-codec fields. Reject contradictory mappings and ambiguous choices.
7. Send the same captured reply through inherent and generic encoders. Compare exact bytes and confirm explicit conversion to the domain value drops vendor metadata.
8. Place a fallback before and after a known field. Reject ties and malformed known content. Exercise separate scalar and element implementations on one type.
9. Compile a borrowed message used before the next receive. Reject use across a buffer mutation and borrowed output from `next_owned`. Drain two messages from one chunk and finish with a truncated third.

SOAP envelope validation, HTTP binding, WSDL, schema generation and signature processing remain outside the XML crate.
