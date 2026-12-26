# XML public API design

Implementation review · UTF-8 XML 1.0 · Rust 1.100 · `no_std` + `alloc`

```rust
let request: Envelope<_> = Command::SetChannel(42).into();
let bytes = request.to_bytes()?;
let received = Envelope::<Command>::decode_exact(&bytes)?;
assert_eq!(received.body, Command::SetChannel(42));
```

A protocol author defines a message once. The same definition works as a document root, a named field or an operation inside a generic envelope. The XML runtime owns names, text, structure and storage. SOAP envelope rules, faults, headers and HTTP binding belong in a separate protocol layer. Service crates own operations and response types.

## Review guide

Start with the [usage guide](GUIDE.md). Run [the telemetry example](examples/soap_stream.rs)
for typed reports and faults, and see [benchmark methodology](BENCHMARKS.md)
for the matching workloads.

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

Use `QName` for values with namespace semantics. Use `Fidelity::Exact` to forward the original message unchanged. When generating
a new fault with a known SOAP code, pair the spelling with
`Encoder::new().root_prefix(SOAP, "env")?`. A prefix can be rebound locally,
so a protocol that interprets arbitrary QName values needs their namespace
context at the point of use.

### Namespace-aware QName scalars

```rust
#[xml(ns = SOAP, rename_all = Case::Pascal)]
struct Code {
    value: QName,
}

let code = Code { value: QName::new(SOAP, "Receiver")? };
let wire = Encoder::new().root_prefix(SOAP, "s")?.to_vec(&code)?;
assert_eq!(Code::decode_exact(&wire)?.value.name(), Name::new(SOAP, "Receiver"));
```

`QName` owns its local name and
shares the namespace URI across values resolved from the same binding. A message
returned by `stream.next_owned::<Code>()?` can stay in a queue while the stream
receives more bytes.

The field type opts into namespace resolution.
Existing strings, including those containing colons, keep their existing behavior.
Use the same type for an attribute, simple content or a named child.

```rust
#[xml(ns = "urn:items")]
struct Payload {
    #[xml(attribute, ns = XSI, name = "type")]
    kind: Option<QName>,

    #[xml(text)]
    item: QName,
}
```

For `<Payload xmlns="urn:items" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="d:Camera" xmlns:d="urn:devices">Lens</Payload>`,
the type is `{urn:devices}Camera` and the item is `{urn:items}Lens`. The
attribute name and its QName value use independent lookups. A late declaration on the same start tag applies
to both.

#### Public surface

- `QName::new(namespace: &str, local: &str) -> Result<QName, ValueError>` validates
  the NCName and namespace characters. The empty URI means no namespace.
  Reject the namespace declaration URI. The XML URI always uses `xml`.
- `QName::name(&self) -> Name<'_>` borrows the expanded name. Provide
  `TryFrom<Name<'_>>` through the same validator. Equality and hashing use the
  URI and local name verbatim. Prefix spelling has no part in identity.
- Implement `XmlDecodeValue`, `XmlEncodeValue`, `XmlDecode` and `XmlEncode` for
  scalar and content positions. The enclosing field supplies the element name.
  No blanket `XmlElement`, standalone lexical `FromStr` or prefix-bearing `Display`.
- Keep storage private. Sharing the URI prevents a long declaration from
  being copied for every short token. Prefer shared ownership with atomics on
  targets that support it and `Rc` elsewhere. Verify `Send + Sync` for owned
  messages on pointer-atomic targets. Avoid changing ordinary reader storage
  solely for this feature. A lazy per-declaration conversion is sufficient.
- A lifetime-bearing alternative could borrow an unchanged local name.
  It would propagate lifetimes through envelopes and complicate owned streaming
  while still needing storage for normalized values. Reconsider after measuring
  QName-heavy feeds.

#### Decoding contract

Follow [XSD QName lexical mapping](https://www.w3.org/TR/xmlschema11-2/#QName)
and the crate's XML 1.0 name rules. Resolve after reference expansion, line
normalization and concatenation of text and CDATA. Trim XML whitespace at both
ends. Reject interior whitespace, an empty token, multiple colons, empty parts
and invalid NCNames. Do not apply Unicode case folding or normalization.

Resolve a prefix against the nearest active declaration on the **value owner**.
An unprefixed value uses the effective default namespace, including in an
attribute value. A reset or absent default yields the empty URI. An unprefixed
attribute *name* still has no namespace. Treat `xml` as predefined, reject
`xmlns:` and reject undeclared prefixes. Never resolve against the Rust type's
configured namespace or the encoder's preferences.

Existing scalar implementations inherit a provided
`XmlDecodeValue::decode_value_in(text: Cow<'de, str>, scope: ValueScope<'_>)`
returning `Result<Self, ValueError>`. Its default calls `decode_value(text)`.
Use `scope.resolve_qname(&str) -> Result<QName, ValueError>` for custom
domain codecs. The view cannot outlive the owner. Context-free
`QName::decode_value` returns `ValueError::MissingNamespaceContext`, even for
bare tokens whose default namespace is unknown. Use `ValueError::Invalid` for
bad syntax and `ValueError::UnboundPrefix` for missing bindings. Keep located
errors attached to the owning field. Model conversion failures follow the
existing peek/retry and consuming stream rules.

The reader holds local declarations until the typed callback returns, including
a handwritten attribute read after text. It restores the parent before reading a
sibling. Ordinary pull readers still release declarations at the end event.
The scope reaches attribute, text, named child, flattened, nullable, repeated
and list-item decoding. A list uses one
owner scope for all tokens. Existing raw string adapters remain context-free.

#### Encoding and replay

A QName codec calls `ValueWriter::qname(Name<'_>) -> Result<(), EncodeError>`. It
requests a lexical token from the current element. Stage needed declarations
with the scalar, then commit the declarations and escaped value together.
The attribute path must plan the attribute name and value together. Collect
all list tokens before sealing the tag. Reject context-free rendering with
`EncodeError::MissingNamespaceContext`. Preserve the inline path for ordinary
values and the existing rollback contract for document encoding.

1. Honor a matching `root_prefix` or `prefix` preference within the active scope.
   Reuse an effective nonempty binding for the URI when no preference applies.
   Otherwise allocate a deterministic free prefix (`q`, `q1`, …) on the owner.
   Reserve element, attribute, preferred and staged prefixes together. Declare
   each binding once. Avoid changing a default namespace to spell a QName.
2. A nonempty URI always emits a prefixed token on fresh output. An empty URI
   emits a bare local name only under an empty default. If the owner is sealed,
   use only bindings already in scope. Return `EncodeError::NamespaceConflict`
   when a declaration or reset cannot be made safely. Never rewrite a restored
   binding that may be used by unknown content.
3. Exact capture forwards bytes unchanged. Preserved replay may reuse lexical
   spelling only after resolving it against the output scope and confirming
   the same expanded name. Re-render semantically when relocation changes the
   binding. Apply this rule to `Preserved<QName>` too, including detached
   values. The `preserved_qname` hook identifies values that need rebinding.
   Explicit `RawText` remains opaque. Semantic replay can choose fresh prefixes.

#### Acceptance cases

| Input or operation | Expected result |
| --- | --- |
| `<Code xmlns:p="A"><Value xmlns:p="B">p:<![CDATA[X]]></Value></Code>` | Content resolves to `{B}X` on both text paths. A following sibling inherits A. |
| `<v xmlns="U" a="T"> T </v>` | Both values resolve to `{U}T`. Attribute name is `{}a`. |
| `<v xmlns="" a="p&#58;T" xmlns:p="U">T</v>` | Attribute value is `{U}T`, text is `{}T`, even if the attribute is read last. |
| `xml:lang`, `a:b:c`, `:T`, `p:`, `p: T`, unbound `z:T` | Only the predefined XML name succeeds without declarations. |
| SOAP `env:Receiver` read from one envelope and written with `root_prefix(SOAP, "s")` | Output contains `s:Receiver`. Decode under every byte split preserves identity. |
| Two QName attributes and a list sharing one URI, with `q` already taken | One new declaration, no duplicate or shadowed assignment. |
| Preserved child rebinds a root prefix, then a sibling uses the root binding | Both values retain their respective URIs. A detached preserved value cannot emit stale text. |
| Queue a decoded `Code`, drain another frame and drop the stream | The queued value still exposes the original URI and local name. |
| Long URI, thousands of repeated names | Storage scales with URI bytes plus tokens. Measure allocations and ordinary scalar throughput. |

[Regression tests](tests/qname.rs) exercise these contracts. The
[SOAP benchmark](benches/soap.rs) measures fault codes and 4,096 list items
sharing a short or 64 KiB namespace URI.

SOAP fault code membership and namespace lookup on detached document nodes remain
separate work. [SOAP fault and subcode rules](https://www.w3.org/TR/soap12-part1/#soapfault)
belong to the protocol layer.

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

`#[xml(xsi_type)]` selects an enum variant by the expanded QName in the
schema instance `type` attribute. Variant names inherit the enum namespace
and support `name` and `ns` overrides. The input default namespace applies to
bare type values. Missing, malformed and unbound selectors fail before fallback.
Use `#[xml(other)] Other(QName)` to retain an unknown expanded name. The
encoder chooses prefixes for both the attribute and its value. Ordinary
`tag = (xml::XSI, "type"), attribute` continues to compare literal strings.

A unit fallback discards the unknown discriminator and emits its own name. Use `Unknown(String)` to keep an unfamiliar text value or selector and `Unknown(RawElement)` for an owned, validated element subtree. A tagged string fallback keeps its selector, applies extension policy to child elements and attributes and discards unmodeled text. Missing selectors and failed known payloads remain errors.

`#[xml(with = hex)]` invokes `hex::encode(&T) -> Result<String, EncodeError>` and `hex::decode(Cow<'de, str>) -> Result<T, ValueError>` for scalar attributes, text and named children. The writer escapes the returned text. `#[xml(cdata)]` applies to a scalar child or a text field. CDATA output splits embedded terminators and preserves carriage returns.

## Field-level booleans

Approved design. Unannotated `bool` fields keep their existing behavior.

```rust,ignore
use xml::{Boolean, xml};

#[xml]
struct Status {
    #[xml(attribute, boolean = Boolean::Numeric)]
    ready: bool,

    #[xml(boolean = Boolean::NonZero)]
    active: bool,

    #[xml(boolean = Boolean::NonZero)]
    #[xw(boolean = Boolean::Text)]
    enabled: Option<bool>,

    visible: bool,
}
```

Expose one non-exhaustive `xml::Boolean` enum. The shared annotation sets both
directions. A directional `#[xr(boolean = ...)]` or `#[xw(boolean = ...)]`
overrides only that direction. This keeps the common case to one annotation
and makes changes in wire spelling explicit at the field.

| Field setting | Accepted after trimming XML whitespace | Output for false / true |
| --- | --- | --- |
| Omitted | `false`, `true`, `0`, `1` | `false` / `true`, or `0` / `1` with `numeric_booleans(true)` |
| `Boolean::Numeric` | `0`, `1` | `0` / `1` |
| `Boolean::Text` | `false`, `true` | `false` / `true` |
| `Boolean::NonZero` | ASCII decimal integers matching `[+-]?[0-9]+` | `0` / `1` |

For example, `#[xw(boolean = Boolean::Numeric)]` alone accepts all four
standard spellings and emits digits. Explicit output takes precedence over
the encoder setting, including in incremental encoding. `as_specified()`
does not change spelling. Keep custom vocabularies such as `yes/no` in `with`
adapters until a protocol requires a shared preset.

`NonZero` checks every digit and returns true if any digit is nonzero.
Use a single scan with no integer conversion or temporary allocation. Existing
XML limits apply. Accept `-0` and `+000` as false, `-002` and `2` as true.
Reject empty tokens, a sign alone, `1x`, `1.0`, non-ASCII digits, internal
whitespace and case variants with `ValueError::Invalid`. An absent optional
field stays absent. Keep the original integer in an integer field if its
magnitude matters.

Apply to scalar attributes, named children and text, including optional
values and individual repeated or list items wherever supported. Keep item
counts, separators, chunking and CDATA handling independent. Reject non-boolean
items, conflicting scalar codecs and duplicate settings in the same direction
at compile time. Leave unannotated codecs and structural markers such as
`xsi:nil` unchanged.

### Replay and regression coverage

Semantic encoding canonicalizes the value. Preserved capture may keep an
unchanged spelling for symmetric mappings. An explicit directional output
or a change of representation must regenerate the affected scalar, including
inside a list. Exact archival replay always retains the original bytes.

For the model above, decode
`<Status ready="1"><active>-2</active><enabled>-2</enabled><visible>0</visible></Status>`.
Expect semantic values `true, true, Some(true), false` and ordinary output
spellings `1, 1, true, false`. Numeric encoder mode changes only the last
spelling to `0`. Preserved output may retain `-2` for `active` and must write
`true` for `enabled`. Test both encoder settings, malformed and very long
tokens, all supported field positions, compile failures and the three fidelity
modes. Compare annotated and ordinary boolean attributes and children on
the same repeated fixture.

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
pub fn receive_buffer(&mut self, max: usize) -> Result<ReceiveBuffer<'_>, DecodeError>;

pub fn next_exact<'de, T>(&'de mut self, len: usize) -> Result<Option<T>, DecodeError>
where
    T: XmlElement + XmlDecode<'de>;

pub fn try_next<'de, T>(&'de mut self) -> Result<Option<T>, DecodeError>
where
    T: XmlElement + XmlDecode<'de>;

pub fn next_borrowed<'de, T>(&'de mut self) -> Result<Option<T>, DecodeError>
where
    T: XmlElement + XmlDecode<'de>;

pub fn next_owned<T>(&mut self) -> Result<Option<T>, DecodeError>
where
    T: XmlElement + for<'de> XmlDecode<'de>;

pub fn remaining(&self) -> &[u8];
pub fn finish(&mut self) -> Result<(), DecodeError>;
```

A result borrowing input prevents buffer mutation until its last use. The higher-ranked bound on `next_owned` requires T to decode from any input lifetime. It cannot retain a borrow of this buffer. These methods return domain values and follow the retention conflict rule of `decode_exact`.

`receive_buffer(max)` lends a nonempty initialized slice up to the remaining budget. `ReceiveBuffer::commit(self, count)` publishes only that prefix. An oversized commit, zero request or full buffer reports a recoverable limit error. Abandoning the borrow preserves unread input. Framing sees only committed bytes, even if initialized storage extends beyond them.

`receive` accepts the whole chunk or reports an error before exceeding the buffer limit. Keep parsing progress across splits within UTF-8, entities and closing tags. Return `Ok(None)` for insufficient input and an error for malformed input. Consume one complete element at a time and expose unread bytes through `remaining`. After draining messages, `finish` accepts a clean boundary and reports truncated input separately from an undrained complete message. A complete HTTP body can go straight to `decode_exact` or `capture_exact`.

`next_exact(len)` waits for the caller-supplied byte count and decodes exactly that document without scanning for the root boundary. The caller tracks the expected length through transport EOF. Invalid lengths are recoverable. Document decoding errors are terminal. `try_next` uses the same validation and retry rules as `peek` and consumes only on success.

A scanner-delimited frame ends at the closing delimiter of the root. Bytes after it belong to the next frame, including inter-message whitespace. `finish()` accepts trailing XML whitespace. For documents with epilog comments or processing instructions, use complete-document decoding. A failed receive leaves pending bytes unchanged. Malformed XML latches the failure. Model errors are retryable only with `peek` and `try_next`. Framing advances incrementally and the typed reader validates each complete message.

`Decoder::decode_located` and `capture_located` add a byte offset and local-name path such as `/Envelope/Body/SetChannel` to the regular error kind. Syntax failures use the parser token offset. Model errors point to the innermost failing element. Regular decoding keeps the compact, matchable `DecodeError`.

`Encoder::new().declaration(true).indent(2).prefix(SOAP, "s")?` configures document output. `expand_empty(true)` selects paired tags and `numeric_booleans(true)` emits 1 and 0. Indentation is deferred until element-only content is known. Restored fragments keep source namespace bindings and layout. Exact replay rejects nondefault formatting. Slice output uses a temporary buffer to avoid partial writes on capacity failure.

### Incremental typed records

`Decoder::records::<T>().under(path)`
selects one required container. The type `T` selects zero or more direct
children. A record becomes available at its own closing delimiter.
Only a successful `finish()` establishes document completion. Keep
`Decoder::stream()` for a sequence of complete messages.

#### Warehouse import

Reuse [Stock and the 30,000-row export](examples/large_inventory.rs).
Here `chunks` supplies slices of at most 4 KiB through transport EOF. Each
generated row fits comfortably in the remaining 252 KiB. For variable-width
rows near the window limit use the clipped reservation below. The transaction
rolls back on drop. The application checks the same invariants as the batch
model.

```rust
let mut rows = decoder.records::<Stock>()
    .under([(NS, "Inventory")])
    .window_bytes(256 * 1024)
    .build()?;

let mut seen = 0usize;
for chunk in chunks {
    rows.receive(chunk)?;
    while let Some(row) = rows.next_owned()? {
        seen += 1;
        if row.sequence as usize != seen || row.location.is_empty() {
            return Err("invalid inventory row".into());
        }
        tx.stage(row)?;
    }
}
let summary = rows.finish()?;
let declared = summary.attribute::<u32>("count")?;
if declared as usize != summary.records {
    return Err("wrong stock count".into());
}
tx.commit()?;
```

An empty `<Inventory count="0"/>` still has metadata. The decoder never
constructs `Inventory`, so its batch validator cannot run. Decoding keeps
representable values. Call a record's `validate()` explicitly where required.

#### SOAP telemetry

```rust
let mut rows = decoder.records::<Reading>()
    .under([(SOAP, "Envelope"), (SOAP, "Body"), (SERVICE, "Report")])
    .build()?;

loop {
    let mut buf = rows.receive_buffer(16 * 1024)?;
    let n = transport.read(&mut buf)?;
    buf.commit(n)?;
    if n == 0 {
        break;
    }
    while let Some(reading) = rows.next_owned()? {
        tx.stage(reading)?;
    }
}
let report = rows.finish()?;
let sequence = report.attribute::<u64>("sequence")?;
tx.commit(sequence, report.records)?;
```

The transport here ends at the document boundary. For persistent connections,
bound reads to the HTTP body. The [report](examples/telemetry/report.xml)
yields Temperature, Spectrum, Vendor and Temperature. The third record
rebinds `t` locally. The fourth inherits the envelope binding again.
The [fault](examples/telemetry/fault.xml) fails with `Missing`. Use the
[typed envelope](examples/telemetry/mod.rs) when the caller needs fault
details, header semantics or enforcement of mutually exclusive operations.

#### Selection and public surface

- `Decoder::records::<T>()` returns a `RecordStreamBuilder<T>` inheriting the
  decoder settings. Require `T: XmlElement + for<'de> XmlDecode<'de>`.
  `under` accepts an iterator of names convertible to `Name`, owns the path
  and matches expanded names from the root. Reject an omitted or empty
  path, invalid local names, a zero window or a path beyond the depth
  limit at build time. `build()` returns
  `Result<RecordStream<T>, DecodeError>`. No new derive syntax.
- Require the root (`Unexpected` on mismatch) and exactly one direct child
  for each subsequent path step (`Missing` or `Duplicate`). Ignore unrelated
  siblings along the way, including a SOAP Header, while validating their
  entire XML. A nested lookalike cannot satisfy a step. A second Body fails
  even if it contains no Report.
- Inside the container, `T::match_name` selects direct children. Both
  `Exact` and explicit `Fallback` yield records. A discriminator such as
  `xsi:type` is resolved inside the selected element. A selected model error
  always fails. For `None`, apply the decoder's child extension policy
  (ignore or deny). Reject non-whitespace character data between records.
  Container attributes are metadata. Apply normal model policies inside
  each record. Reject retention requiring capture with `PolicyConflict`
  at configuration or first affected model.
- This uses the standalone wire name of `T`. A field alias on an enclosing
  struct is invisible. Prefer a dedicated wire type for an alias. Revisit
  an explicit final step such as `.at([(NS, "Inventory"), (NS, "Item")])`
  if a shared payload routinely has several field names. A single final
  name would restrict element-choice enums and repeat ordinary names.
- `RecordStream<T>` has the same `receive` and `receive_buffer` contracts as
  the message stream. `next_owned(&mut self) -> Result<Option<T>, DecodeError>`
  delivers one record or returns `None` after exhausting current progress.
  Drain after every receive. No borrow into mutable storage escapes.
- `finish(&mut self) -> Result<RecordSummary, DecodeError>` checks EOF,
  including legal epilog comments and processing instructions. It never
  discards a pending record. `Undrained` allows draining and retry.
  Empty input, whitespace alone and truncated XML report retryable
  `Xml(Incomplete)`. The caller may supply more bytes and finish again.
  A second root or trailing garbage fails.
  Success seals the stream. Later calls after success return `Unexpected`.
  The owned summary exposes `records: usize` and `bytes: usize` plus
  `attribute::<V>(name)` with the typed attribute rules of `ElementReader`,
  including namespace scope and `Missing` for absent names.
- Other XML, model, selection and document limit failures latch. Return the same
  successful prefix and first failure for every admissible chunk split.
  Report byte offsets relative to the original document. Never prevalidate
  later UTF-8 before yielding an earlier complete record. All outputs are
  provisional until EOF and application checks succeed.

#### Storage and implementation constraints

Keep `Limits.bytes` and `elements` cumulative across compaction. Raise both
for larger exports. Apply depth from the document root, attributes per
element and text limits independent of transport splits. Count each source
element once. Use checked arithmetic.

`window_bytes` defaults to `Limits.bytes` and must be positive. Bound pending
wire bytes (unread input, partial token and in-progress record) by the
smaller limit. Grow on demand. Reserve a separate window-sized budget for
retained source material such as open names, namespace declarations and
container metadata, including shadowed bindings. Parser indexes, allocator
overhead, decoded values and caller storage are additional costs. Never
allocate in proportion to the declared count.

A receive or commit exceeding available space returns a recoverable
`Xml(Limit)` without publishing bytes. Split and drain, or use the clipped
writable buffer. If a full window cannot advance after draining,
`next_owned` returns a terminal `Xml(Limit)` instead of stalling. Accept a closing byte
exactly at capacity. Allow an EOF probe at the cumulative byte limit by
enforcing that limit on consumption in document order.

Retain offsets and owned ancestor scopes across refills. Advance a resumable
scanner over skipped content and record boundaries. Decode one contiguous
record in its inherited scope, with local declarations taking precedence.
Avoid synthetic wrapper markup, self-references and rescanning incomplete
prefixes. Keep the core sans I/O, safe Rust and `no_std + alloc`.

#### Acceptance criteria

- Compare inventory rows and all four SOAP values to whole-document decode.
  Exercise empty, absent and duplicate containers, Header decoys, unknown
  children, fallback variants, QName shadowing and malformed skipped data.
- Split small fixtures at every byte, including UTF-8, entities, CDATA,
  comments and end tags. Require early delivery before the parent closes.
  Check rollback after bad counts, late invalid UTF-8, truncation and a
  second root. Exercise abandoned reservations and undrained EOF retries.
- Test exact and one-over limits, long skipped siblings, inherited bindings,
  compaction and single-byte feeds. Measure peak retained storage at fixed
  width for 30,000 and 300,000 rows with adjusted cumulative limits.
  Benchmark time to first record, throughput and allocation counts against
  whole-document decode with identical checks, using both receive paths.
  Require bounded retention as row count grows and linear scan work.

### Incremental typed record encoding

Build one document from a chain of wrapper
elements and zero or more typed direct children. The caller owns the output
buffer, chooses when to send it and supplies the document boundary. No new
derive syntax, transport traits or runtime dependencies.

#### Warehouse export

Reuse [Stock](examples/large_inventory.rs) and the same path as the
[incremental decoder](#incremental-typed-records). Here `count: u32` is
known before writing. The source yields one owned stock record at a time.
The driver writes to a temporary file and publishes it only after success.

```rust
let encoder = Encoder::new().root_prefix(NS, "w")?;
let mut rows = encoder.records::<Stock>()
    .under([(NS, "Inventory")])
    .window_bytes(256 * 1024)
    .build()?;
rows.attribute("count", &count)?;

let mut out = Vec::with_capacity(64 * 1024);
for row in source {
    if rows.records() >= count as usize
        || row.sequence as usize != rows.records() + 1
        || row.location.is_empty()
    {
        return Err("invalid inventory row".into());
    }
    rows.encode_into(&row, &mut out)?;
    if out.len() >= 64 * 1024 {
        file.write_all(&out)?;
        out.clear();
    }
}
if rows.records() != count as usize {
    return Err("wrong stock count".into());
}
rows.finish_into(&mut out)?;
file.write_all(&out)?;
file.flush()?;
```

The flush threshold controls batching. A single append may cross it.
A count attribute cannot be backpatched after the opener leaves the process.
For an unknown-length source omit an optional count, or count first or spool
the source when the protocol requires one. Never infer a protocol invariant
from an attribute's spelling.

#### SOAP telemetry export

```rust
let encoder = Encoder::new()
    .root_prefix(SOAP, "s")?
    .root_prefix(SERVICE, "t")?;
let mut rows = encoder.records::<Reading>()
    .under([(SOAP, "Envelope"), (SOAP, "Body"), (SERVICE, "Report")])
    .build()?;
rows.attribute("sequence", &sequence)?;

let mut out = Vec::new();
for reading in readings {
    rows.encode_into(&reading, &mut out)?;
    socket.write_all(&out)?;
    out.clear();
}
rows.finish_into(&mut out)?;
socket.write_all(&out)?;
```

Use the [telemetry model](examples/telemetry/mod.rs) unchanged. The first
successful append starts the Envelope, Body and Report before the first
Reading. A following append emits only its Reading and any indentation.
Finishing closes Report, Body and Envelope in reverse order. The example
assumes a blocking driver that aborts the message on I/O failure. HTTP
framing, including a streaming body when the length is unknown, belongs
to the driver.

#### Public contract

- `Encoder::records::<T>(&self) -> RecordEncoderBuilder<T>` snapshots the
  encoder settings. Require `T: XmlElement + XmlEncode`. Each value is
  borrowed only for its call. The stream fixes one `T`. A borrowed model
  can reference a shared source that lives across the loop. Use owned
  fields for records built from scratch storage overwritten on each read.
  The builder owns an expanded-name path
  supplied by `under`, using the same iterator conversions as decoding.
  Calling `under` again replaces the path. `window_bytes(usize)` sets the
  per-part output limit, defaulting to `Limits::default().bytes` (8 MiB).
- `build() -> Result<RecordEncoder<T>, EncodeError>` validates a nonempty
  path from root through container, namespace preferences and a positive
  limit. An absent or empty path or zero limit yields `InvalidValue`.
  Apply the writer's ordinary XML name and namespace errors. Wrapper
  elements contain only the next path element or records. Version one
  supports attributes on the innermost container only. Use whole-model
  encoding or `Writer` for sibling headers, ancestor attributes, mixed
  wrapper content or trailers supplied by the application.
- `attribute(name, &value) -> Result<(), EncodeError>` follows
  `ElementWriter::attribute` with `XmlEncodeValue + ?Sized`. Render at
  the call in the container's namespace scope. Retain the encoded result,
  never the reference. Reject duplicate expanded names and attempts after
  the first successful record. A failed attribute leaves prior attributes
  and namespace choices intact.
- `encode_into(&mut self, value: &T, out: &mut Vec<u8>) -> Result<(), EncodeError>`
  appends one complete child using `value.element_name()` and its nested
  `xml_encode` hook. This admits element-choice enums, discriminators and
  borrowed models. A record cannot supply its own document declaration.
  Apply normal nested embedding rules, including `ExactEmbedding` for
  exact document replay. Honor ordinary protocol checks and the explicit
  `as_specified()` override. XML checks always apply. No enclosing model
  exists to run batch validators.
- `records(&self) -> usize` and `bytes(&self) -> usize` count successful
  records and appended XML bytes only. Exclude preexisting buffer content
  and transport framing. These are encoding counters, independent of
  delivery. Reserve room for the entire closing suffix in checked byte
  arithmetic on every append. Report `InsufficientCapacity` on overflow,
  including when the cumulative size would exceed `usize::MAX`.
- `finish_into(&mut self, out: &mut Vec<u8>) -> Result<(), EncodeError>`
  completes exactly one document. With no records it appends the complete
  empty document, including any attributes. Respect `expand_empty`.
  After success the counters remain readable and all mutations, including
  a second finish, fail with `Xml(State)`. Dropping never writes a suffix.

#### Output ownership and failure boundaries

A successful call commits its bytes and state together. The caller may clear,
rotate, prepend transport data to or replace the destination between calls.
Concatenating each appended suffix exactly once in order yields the document.
A returned error restores the destination's original length and contents,
record and byte counts, pending opener, prefix choices and layout state.
Capacity may grow. Report XML error offsets relative to the document start
regardless of previous flushes or unrelated bytes in the destination.
Retry a corrected value without repeating prior rows.
Custom codec side effects outside the writer cannot be undone.

On a short write advance only the driver's sent cursor. On `WouldBlock`
retain the buffer and cursor. Resume at `&out[sent..]` without re-encoding.
If cancellation leaves progress unknown, abandon the transport. A late
failure cannot revoke earlier output. For all-or-nothing visibility, stage
the document before publication. The receiver must still verify completion.

The alternative `socket.write_all(rows.encode(&reading)?)?` would borrow
encoder-owned bytes through the write and simplify a blocking loop. Prefer
`encode_into` for the existing buffer convention, cheap batching and
independent short-write state. Revisit borrowed output if profiling shows
staging copies dominate immediate single-record delivery.

#### Bounded state and wire compatibility

- Limit the serialized opener, each record and the closing suffix
  independently, including escaping, declarations and layout. Charge the
  separator before a record to that record. The first call can append up
  to two windows. Check the empty-document representation as one window
  before finishing an empty export. A failed empty finish leaves the
  encoder open to a nonempty export. Preflight the nonempty closing suffix
  before the first publication. Report `EncodeError::InsufficientCapacity`
  on a size violation. Never split a record on failure.
- Enforce the budget while growing encoded output, including escape expansion
  and deferred indentation. A final length check after unbounded staging
  is insufficient. Retained state scales with wrapper metadata and the
  largest in-flight record, independent of sibling count. The window is
  a wire-byte budget. Caller buffers, model allocations, scalar conversion
  scratch, namespace tables and allocator overhead are additional costs.
- Preserve one declaration, root binding order, local prefix scoping,
  boolean spelling, QName values and `xsi:type`. For equivalent generated
  models with the same names, order and settings require byte equality
  with `Encoder::to_vec`. Keep the wrapper start-tag bytes or equivalent
  owned binding state and exact closing spellings. The current writer
  uses old output offsets for these operations. Never read an earlier
  caller buffer or rebuild the entire wrapper for every record.
- Wrapper content is element-only, so emit its indentation incrementally.
  Keep mixed-content decisions inside the current record. Release sibling
  offsets and namespace declarations at each successful boundary. Avoid
  re-running user codecs for sizing. Keep the core safe Rust and
  `no_std + alloc`.

#### Encoder acceptance criteria

- Compare complete bytes against the 30,000-row inventory and typed SOAP
  report with compact and indented output, declarations, empty wrappers,
  prefix shadowing, QName selectors, Unicode and escaping. Decode the
  concatenation both ways and compare values and counts.
- Rotate prefilled buffers on every call. Split writes at every byte on
  small fixtures, including inside UTF-8 and entities. Check short writes,
  cancellation, zero records, repeated finish and late attributes.
- Exercise exact limits and one-byte overflow on each part. Test counter
  overflow near `usize::MAX`, retry after an oversized empty finish and
  shared-source borrowed records over multiple calls.
- Inject a failure after emitting nested content and namespace declarations on
  the first and a later record. Retry and compare to a clean export.
  Verify checked encoding, explicit protocol bypass and malformed XML
  rejection. Check that a failed first record still permits attributes.
- Measure peak retained storage for 30,000 and 300,000 equal-width rows
  with a fixed flush threshold, including indentation. Benchmark first
  output, full throughput and allocations against equivalent whole-model
  encoding and per-record versus batched draining. Keep transport time
  outside the codec measurements.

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

## Blocking readers and writers

The optional `std` feature keeps the default features and the
`no_std + alloc` codec unchanged.

```rust
let bytes: Vec<u8> = request.to_bytes()?;
request.encode_into(&mut packet)?;
let reply: Reply = xml::from_reader(&mut body)?;
xml::to_writer(&mut output, &reply)?;
```

The first two calls already allocate a complete UTF-8 document or append
to an existing vector respectively. Use them directly for memory output.
A binary field inside XML is a separate choice such as `#[xml(base64)]`.

For one finite document, expose `xml::from_reader` and `xml::to_writer`
with default settings and matching configured methods
`decoder.from_reader::<Reply>(&mut body)` and
`encoder.to_writer(&mut output, &reply)`. Borrow a possibly unsized
`std::io::Read` or `std::io::Write`. Read through EOF within the decoder
byte budget, probing at most one excess byte to distinguish exactly full
input from overflow. Decode the entire document including its epilog into
an owned model. Stage one document before writing, so encoding failure
sends nothing. Complete short writes and leave flushing to the caller.
An I/O failure can leave a prefix on the wire. Do not retry the whole
message automatically.

```rust
let mut frames = decoder.stream();
while let Some(reply) = frames.read_next::<Reply>(&mut socket)? {
    handle(reply)?;
}
```

For consecutive roots, keep the same stream across calls. Drain buffered
messages before reading, retain surplus bytes, and return the first complete
root without waiting for EOF. At EOF return `None` only after `finish()`
accepts the suffix. Preserve the existing framing and terminal error rules.
Retry interrupted operations. Keep I/O failures distinct from codec failures
in `xml::ReadError` and `xml::WriteError`. Use the existing caller-driven
buffers for nonblocking I/O and the record APIs for documents larger than
the staging budget. A persistent socket is never an EOF-delimited HTTP body.

## Native asynchronous I/O

```rust
let reply: Reply = xml::from_async_reader(&mut body).await?;
xml::to_async_writer(&mut output, &reply).await?;

let mut frames = decoder.stream();
while let Some(reply) = frames.read_next_async::<Reply>(&mut socket).await? {
    handle(reply)?;
}
```

Approved API design. Enable `tokio = ["std", "dep:tokio"]` with the workspace
Tokio dependency. Keep the current defaults, Rust 1.100 and the sans-IO core.
Use the workspace's existing Tokio feature set, which includes more than
`io-util`. No executor startup, spawned tasks, timers, socket ownership or
transport policy in XML. Other runtimes can already drive the buffer APIs.

### Public contract

| Entry point | Result inside the future |
| --- | --- |
| `xml::from_async_reader::<T>(&mut input)` | `Result<T, ReadError>` |
| `decoder.from_async_reader::<T>(&mut input)` | `Result<T, ReadError>` |
| `xml::to_async_writer(&mut output, &value)` | `Result<(), WriteError>` |
| `encoder.to_async_writer(&mut output, &value)` | `Result<(), WriteError>` |
| `frames.read_next_async::<T>(&mut input)` | `Result<Option<T>, ReadError>` |
| `rows.read_next_async(&mut input)` on `RecordStream<T>` | `Result<Option<T>, ReadError>` |

Use inherent methods on `Decoder`, `Encoder`, `Stream` and `RecordStream`.
The free functions use default settings. Borrow `&self` for configuration
and `&mut self` for streaming state. Accept `&mut (impl AsyncRead + Unpin +
?Sized)` or the corresponding `AsyncWrite`. Keep the same owned decode
bound `T: XmlElement + for<'de> XmlDecode<'de>` and borrowed encode input
`&T` with `T: XmlElement + XmlEncode`. No blanket `Send`, `Sync` or
`'static` constraints. Use the existing error variants and sources.

### Boundaries and cancellation

* **Finite document.** Read through EOF into one bounded buffer, probing at
  most one byte past the byte limit with saturating arithmetic. Check the
  epilog and model through `decode_exact`. Pass a body delimited by the
  transport. For a declared length also check for short EOF at the transport
  boundary. Dropping this future discards its staged prefix. Keep the
  original future pinned and pass a mutable borrow of it to the timeout
  if the same read must continue.
* **Consecutive roots.** Drain `next_owned` before any read. Borrow at most
  8 KiB via `receive_buffer`, await a single read and commit the exact count
  before yielding again. Never issue a zero-length read. On EOF drop the
  loan, check `finish()` and return `None` only on clean completion. Preserve
  surplus bytes, terminal errors and full-window behavior from `read_next`.
  Cancellation leaves committed bytes in the stream. Retry with the same
  stream, reader and model. A complete buffered root needs no socket poll.
* **Records.** Use the same drain and commit discipline, respecting the
  record window. Here `None` means transport EOF only. The caller must call
  `finish()` exactly once to validate the suffix and obtain the summary.
  Finishing inside the adapter would seal the stream and lose metadata.
  Discard provisional effects on any failure. Bind input to one report.
* **Output.** Stage with the configured encoder before writing. A codec
  failure sends nothing. Handle short writes, retry interruptions and
  report zero progress as `WriteZero`. Never flush or shut down implicitly.
  A dropped one-shot future or I/O error may leave an accepted prefix.
  Abandon that transport on uncertain progress. Never resend from byte zero.
* **Scheduling.** Retry interrupted reads. Bound consecutive immediately
  ready I/O attempts per poll, including interrupts, with a cooperative
  yield between committed chunks. A yield must never separate a successful
  read from commit or a decoded item from its return. Parsing and encoding
  remain synchronous CPU work. Use records for long reports.

### Incremental transfers

```rust
let mut rows = decoder.records::<Reading>().under(["Report"]).build()?;
while let Some(row) = rows.read_next_async(&mut body).await? {
    stage(row)?;
}
let summary = rows.finish()?;
commit(summary)?;
```

Reuse caller-owned output and Tokio's advancing slice for cancellation
during a write. Keep `pending` outside any cancellable future. On cancellation
resume with that same slice and writer. The offset counts bytes accepted
by the writer, not delivery to the peer. On transport failure abort the
exchange. Attach flushing to the application's delivery boundary.

```rust
use tokio::io::AsyncWriteExt;
let mut rows = encoder.records::<Reading>().under(["Report"]).build()?;
let mut out = Vec::new();
for reading in readings {
    rows.encode_into(&reading, &mut out)?;
    let mut pending = out.as_slice();
    output.write_all_buf(&mut pending).await?;
    out.clear();
}
rows.finish_into(&mut out)?;
let mut pending = out.as_slice();
output.write_all_buf(&mut pending).await?;
output.flush().await?;
```

Do not add an async record encoder that advances the record count and
then hides a partially written buffer inside a disposable future. The
same slice technique works with `request.to_bytes()?` for single messages.
For example, if the writer accepted 37 of 100 bytes before the timeout,
the second call offers only the remaining 63 bytes. The enclosing driver
must stay alive to retain that progress.

```rust
use tokio::io::AsyncWriteExt;
let bytes = request.to_bytes()?;
let mut pending = bytes.as_slice();
match tokio::time::timeout(deadline_duration, output.write_all_buf(&mut pending)).await {
    Ok(result) => result?,
    Err(_) => output.write_all_buf(&mut pending).await?,
}
```

This example treats the timeout as a soft deadline. For a hard deadline,
close the transport instead of continuing the write.

### Verification before integration

* Script `Pending`, interrupted operations, one-byte reads, split UTF-8,
  multiple roots per read, exact limits, overflow probes, trailing markup,
  premature EOF and terminal errors. Compare results with blocking paths.
* Drop a read after every byte split and retry against the same stream.
  Verify no duplicate records, retained read-ahead and final metadata.
  Include a truncated report after its last valid row.
* Force partial writes, cancellation, zero writes and error after progress.
  Assert exact bytes on resumed slice output, no writes on validation error
  and no hidden flush. Exercise backpressure with a small Tokio duplex pair.
* Compile with defaults, std only, Tokio with and without derives, and
  bare-metal defaults. Check ordinary Send-capable models on a spawned task
  and local-only adapters on a current-thread runtime.
* Compare blocking and async slice readers and writers on the same model,
  then measure record throughput, bounded window use and scheduling under
  backpressure separately. Keep runtime setup outside timed iterations.
