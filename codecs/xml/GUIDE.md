# Writing a protocol codec

The default `derive` feature provides the `#[xml]` attribute. Apply it once to
generate both directions. The examples below use the Rust 2024 edition.

## Guided walkthroughs

Pick the shape of the input first. Each example runs independently.

* **One document.** [Decode an inventory and write it back](#start-with-a-message),
  then [map collections and optional values](#model-the-wire-shape) or
  [adapt device flags](#choose-a-boolean-spelling).
* **Files and sockets.** [Use byte buffers and blocking I/O](#byte-buffers-and-blocking-io)
  with an existing reader or writer.
* **Tokio.** [Read and write asynchronously](#asynchronous-io-with-tokio)
  and keep framing state across cancellation.
* **A SOAP exchange.** [Build a request](#compose-a-soap-body), then
  [distinguish a service reply from a SOAP fault](#handle-a-soap-reply-or-fault).
* **A gateway.** [Check protocol rules](#check-protocol-rules-and-build-negative-fixtures)
  and [choose which vendor extensions and spellings survive forwarding](#choose-what-to-keep).
* **One large document.** [Read records incrementally](#read-records-before-the-document-ends)
  and [write a report in batches](#write-records-into-reusable-buffers).
* **Multiple documents on one connection.** [Drain complete messages from partial reads](#receive-a-stream)
  or [use a length supplied by the transport](#known-lengths-and-model-dispatch).

## Start with a message

Keep identifiers as strings when leading zeros matter. Explicitly model
repeated children and constrain their count at the field boundary.

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use xml::{Case, Encoder, xml};

    const NS: &str = "urn:example:inventory";
    #[xml(ns = NS, rename_all = Case::Pascal)]
    #[derive(Debug, PartialEq)]
    struct Inventory {
        #[xml(attribute)]
        revision: u32,
        #[xml(name = "Device", min = 1, max = 64)]
        devices: Vec<Device>,
    }

    #[xml(ns = NS, rename_all = Case::Pascal)]
    #[derive(Debug, PartialEq)]
    struct Device {
        serial_number: String,
        location: Option<String>,
    }

    let source = br#"<Inventory xmlns="urn:example:inventory" revision="3">
        <Device><SerialNumber>0007</SerialNumber><Location>Lab &amp; Field</Location></Device>
    </Inventory>"#;
    let inventory = Inventory::decode_exact(source)?;
    assert_eq!(inventory.devices[0].serial_number, "0007");
    assert_eq!(inventory.devices[0].location.as_deref(), Some("Lab & Field"));

    let encoder = Encoder::new().root_prefix(NS, "inv")?;
    let mut buffer = Vec::new();
    encoder.encode_into(&inventory, &mut buffer)?;
    assert_eq!(Inventory::decode_exact(&buffer)?, inventory);
    Ok(())
}
```

The element namespace comes from the type. Named children inherit it, and
`#[xml(ns = "")]` selects a child with no namespace. An unprefixed attribute
such as `revision` has no namespace even under an XML default namespace.
For a named nested field, the parent determines the field tag and the nested
type controls its contents. Use `#[xml(element)]` for the nested type's own tag.

When the document is already a `&str`, use `xml::from_str::<Inventory>(text)?`.
Generated codecs skip redundant UTF-8 validation and still check XML characters,
structure and limits. Use `Reader::from_text_with_limits(text, limits)` for
custom bounds. Pass incoming bytes directly to `Inventory::decode_exact`.

Use `String` for owned text. A borrowed `&str` works when the value is a single
unchanged slice. Use `Cow<'a, str>` when references, line endings or split
text may require allocation. A plain `String` containing `d:Camera` carries
only the spelling. Use `QName` when the namespace is part of the value.

## Byte buffers and blocking I/O

Use `to_bytes()` for an owned UTF-8 document or `encode_into` to append
directly to a reusable buffer. Both work with the default features. A
`Vec<u8>` **field** is different. Use `#[xml(base64)]` on that field for
a binary payload carried inside XML.

Enable the optional `std` feature for the reader and writer calls below.
The example uses slices and a vector in place of a file or socket.

```rust
use xml::{Decoder, xml};

#[xml]
#[derive(Debug, PartialEq)]
struct Notice {
    #[xml(attribute)]
    sequence: u32,
    #[xml(text)]
    message: String,
}

let first = Notice { sequence: 1, message: "A & B".into() };
let bytes: Vec<u8> = first.to_bytes()?;
assert_eq!(bytes, br#"<Notice sequence="1">A &amp; B</Notice>"#);
assert_eq!(Notice::decode_exact(&bytes)?, first);

# #[cfg(feature = "std")] {
let mut file = Vec::new();
xml::to_writer(&mut file, &first)?;
let saved: Notice = xml::from_reader(&mut file.as_slice())?;
assert_eq!(saved, first);

let second = Notice { sequence: 2, message: "Ready".into() };
let mut packet = bytes;
second.encode_into(&mut packet)?;
let mut socket = packet.as_slice();
let mut frames = Decoder::default().stream();
assert_eq!(frames.read_next::<Notice>(&mut socket)?, Some(first));
assert_eq!(frames.read_next::<Notice>(&mut socket)?, Some(second));
assert_eq!(frames.read_next::<Notice>(&mut socket)?, None);
# }
# Ok::<(), Box<dyn std::error::Error>>(())
```

* **One finite input.** `from_reader` waits for EOF and validates the whole
  document, including anything after the root. Use a file or an HTTP body
  reader bounded by the transport. Passing a live TCP connection can block.
  Use `decoder.from_reader::<Notice>(&mut input)` to set a custom byte budget
  on the decoder. Overflow detection can consume one extra byte.
* **Consecutive roots.** Keep one `Stream` per connection. `read_next` stops
  at the closing tag and retains any following bytes for the next call.
  Clean EOF yields `None`. Truncated XML yields a decoding error.
* **Output.** `to_writer` stages a full document before the first write.
  Use `encoder.to_writer(&mut output, &first)` for configured output.
  Flush buffered transports yourself. A write error can leave a prefix on
  the wire. For larger documents, [write records in batches](#write-records-into-reusable-buffers).

## Asynchronous I/O with Tokio

Enable the `tokio` feature. Use `from_async_reader` for an EOF-delimited
body. For consecutive messages, keep one stream per connection. The example
uses a tiny duplex buffer so the writer must wait for the reader.

```rust
# #[cfg(feature = "tokio")]
# tokio::runtime::Builder::new_current_thread().build()?.block_on(async {
use xml::{Decoder, xml};

#[xml]
#[derive(Debug, PartialEq)]
struct Notice(String);

let wire = b"<Notice>Lab &amp; Field</Notice>";
let first: Notice = xml::from_async_reader(&mut wire.as_slice()).await?;
assert_eq!(first.0, "Lab & Field");

let (mut tx, mut rx) = tokio::io::duplex(8);
let send = async move {
    xml::to_async_writer(&mut tx, &first).await?;
    xml::to_async_writer(&mut tx, &Notice("Ready".into())).await
};
let receive = async move {
    let mut frames = Decoder::default().stream();
    let mut messages = Vec::new();
    while let Some(notice) = frames.read_next_async::<Notice>(&mut rx).await? {
        messages.push(notice.0);
    }
    Ok::<_, xml::ReadError>(messages)
};
let (sent, received) = tokio::join!(send, receive);
sent?;
assert_eq!(received?, ["Lab & Field", "Ready"]);
# Ok::<(), Box<dyn std::error::Error>>(())
# })?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

A cancelled framed read can resume with the same stream and reader.
A finite read owns its staging buffer. Keep that future pinned and pass a
mutable borrow to the timeout if it must resume. Both finite operations
stage a complete document. Parsing and encoding use the calling task.

For a large report, `RecordStream::read_next_async` yields provisional
rows. You can move the stream into a Tokio task and return the summary.
At `None`, call `finish()?` to validate the suffix before committing effects.
The [record decoding walkthrough](#read-records-before-the-document-ends)
explains how to set the window and document limits.

```rust
# #[cfg(feature = "tokio")]
# tokio::runtime::Builder::new_current_thread().build()?.block_on(async {
use xml::{Decoder, xml};

#[xml(ns = "urn:meter")]
struct Reading(u64);

let mut input = b"<Batch xmlns:m='urn:meter' count='2'>\
    <m:Reading>120</m:Reading><m:Reading>85</m:Reading></Batch>".as_slice();
let task = tokio::spawn(async move {
    let mut rows = Decoder::default()
        .records::<Reading>()
        .under(["Batch"])
        .window_bytes(16 * 1024)
        .build()?;
    let mut total = 0u128;
    while let Some(Reading(value)) = rows.read_next_async(&mut input).await? {
        total += u128::from(value);
    }
    Ok::<_, xml::ReadError>((total, rows.finish()?))
});
let (total, summary) = task.await??;
assert_eq!(summary.records, summary.attribute::<usize>("count")?);
assert_eq!(total, 205);
# Ok::<(), Box<dyn std::error::Error>>(())
# })?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

A cancelled `to_async_writer` may leave an unknown prefix written. Abandon
that transport if progress is uncertain. For resumable output, keep the
byte slice outside the cancelled operation. The next attempt starts at
the first unsent byte. Flush explicitly at the application's boundary.

```rust
# #[cfg(feature = "tokio")]
# tokio::runtime::Builder::new_current_thread().build()?.block_on(async {
use tokio::io::AsyncWriteExt;
use xml::xml;

#[xml]
struct Notice(String);

let bytes = Notice("Ready".into()).to_bytes()?;
let mut pending = bytes.as_slice();
let mut output = Vec::new();
output.write_all_buf(&mut pending).await?;
output.flush().await?;
assert_eq!(output, bytes);
# Ok::<(), Box<dyn std::error::Error>>(())
# })?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Compose a SOAP body

A unit variant represents an empty operation. The envelope can wrap any
element choice, so adding a command only changes the service enum.

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use xml::{Case, Encoder, xml};
    const SOAP: &str = "http://www.w3.org/2003/05/soap-envelope";
    const DEVICE: &str = "http://www.onvif.org/ver10/device/wsdl";

    #[xml(from, ns = SOAP, rename_all = Case::Pascal)]
    struct Envelope<T> {
        #[xml(wrapped)]
        body: T,
    }

    #[xml(ns = DEVICE, rename_all = Case::Pascal)]
    #[derive(Debug, PartialEq)]
    enum Operation {
        GetDeviceInformation,
        SetHostname { name: String },
    }

    let request: Envelope<_> = Operation::SetHostname { name: "camera-07".into() }.into();
    let wire = Encoder::new().root_prefix(SOAP, "env")?.prefix(DEVICE, "d")?
        .to_vec(&request)?;
    let received = Envelope::<Operation>::decode_exact(&wire)?;
    assert_eq!(received.body, request.body);
    Ok(())
}
```

Use `root_prefix` for bindings shared across a generated document and `prefix`
for bindings needed only on some paths. The decoder matches namespace URI
and local name independently of those choices. For a shared tag whose
payload is selected by an XML Schema instance type, use `#[xml(xsi_type)]`.
A plain `tag = "kind", attribute` selector compares strings. With
`xsi_type`, a fallback such as `#[xml(other)] Vendor(QName)` retains the
expanded type name. Capturing the original input also lets you forward
unmodeled content.

Each emitted enum label must belong to just one variant across both input
and output mappings. An ambiguous label returns `EncodeError::InvalidValue`,
even with `as_specified()`. A catch-all cannot emit a known variant's label.
Unit catch-alls emit their own name. Use a payload to retain an unknown label
or element.

## Handle a SOAP reply or fault

After sending `GetDeviceInformation`, the driver needs either the camera's
serial number or a reason the request failed. Both replies have the same
envelope. Let the first element inside `Body` select the enum variant.

1. Keep the envelope in the SOAP namespace. Use `wrapped` so the enum
   selects the element **inside** `Body`.
2. Put the success variant in the device namespace. Switch back to SOAP
   for the fault and its fields. Model only the fields the driver reads.
3. Decode both wire samples with the same entry point. Match the fault
   code by expanded name so a different prefix cannot change its meaning.

```rust
use xml::{Case, Name, QName, xml};

const SOAP: &str = "http://www.w3.org/2003/05/soap-envelope";
const DEVICE: &str = "http://www.onvif.org/ver10/device/wsdl";

#[xml(ns = SOAP, rename_all = Case::Pascal)]
struct Envelope {
    #[xml(wrapped)]
    body: Reply,
}

#[xml(ns = DEVICE, rename_all = Case::Pascal)]
enum Reply {
    GetDeviceInformationResponse { serial_number: String },
    #[xml(ns = SOAP)]
    Fault {
        #[xml(ns = SOAP)]
        code: Code,
        #[xml(ns = SOAP)]
        reason: Reason,
    },
}

#[xml(ns = SOAP, rename_all = Case::Pascal)]
struct Code { value: QName }

#[xml(ns = SOAP, rename_all = Case::Pascal)]
struct Reason { text: Vec<String> }

let success = br#"<Envelope xmlns="http://www.w3.org/2003/05/soap-envelope">
  <Body>
    <GetDeviceInformationResponse xmlns="http://www.onvif.org/ver10/device/wsdl">
      <Manufacturer>North &amp; West</Manufacturer>
      <Model>Outdoor</Model><FirmwareVersion>1.2</FirmwareVersion>
      <SerialNumber>0007</SerialNumber><HardwareId>rev2</HardwareId>
    </GetDeviceInformationResponse>
  </Body>
</Envelope>"#;
let fault = br#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope">
  <s:Body>
    <s:Fault>
      <s:Code><s:Value>s:Receiver</s:Value></s:Code>
      <s:Reason><s:Text xml:lang="en">Camera busy</s:Text></s:Reason>
    </s:Fault>
  </s:Body>
</s:Envelope>"#;

let Reply::GetDeviceInformationResponse { serial_number } =
    Envelope::decode_exact(success)?.body else { panic!("unexpected fault") };
assert_eq!(serial_number, "0007");

let Reply::Fault { code, reason } =
    Envelope::decode_exact(fault)?.body else { panic!("expected a fault") };
assert_eq!(code.value.name(), Name::new(SOAP, "Receiver"));
assert_eq!(reason.text, ["Camera busy"]);
# Ok::<(), xml::DecodeError>(())
```

A SOAP fault is a successfully decoded reply. In a driver, match both
variants and report the fault separately from a decoding error. Try changing
`s:Receiver` to `other:Receiver` without declaring `other`. The XML text is
still legal, but decoding it as a `QName` fails.

This model intentionally drops the other device fields and the language of
each translation. To forward the original reply, [capture the envelope](#choose-what-to-keep)
before extracting the serial number.

Keep the reply choice even for a service that returns a list. A body modeled
as just `Vec<Device>` allows zero devices. With unknown elements ignored, a
fault or a device in the wrong namespace can look like an empty success.
Use a required response wrapper where the service defines one. For a closed
model, `ExtensionPolicy::Deny` rejects unmodeled content, including fields
this partial example deliberately skips.

A driver must also inspect headers targeted at its SOAP roles. An unsupported
mandatory header requires a fault before processing the body. Rejecting all
unknown fields cannot distinguish those headers from optional extensions.
See [SOAP 1.2 processing](https://www.w3.org/TR/soap12-part1/#procsoapmsgs)
and the [rule for a fault as the sole body child](https://www.w3.org/TR/soap12-part1/#soapfault).

## Model the wire shape

| Rust mapping | Wire contract |
| --- | --- |
| `T`, `Option<T>`, `Vec<T>`, `[T; N]` | One, optional, repeated, or exactly N occurrences |
| `Option<Nullable<String>>` | Missing, explicit nil, empty string, or nonempty text |
| `#[xml(list)]` | One whitespace-separated list |
| `#[xml(list(separator = ","), chunk_size = 8)]` | Comma-separated groups of up to eight items, full except the last |
| `#[xml(list, chunks = 3)]` | Three nonempty, balanced groups |
| `#[xml(base64)]`, `#[xml(hex)]` | One binary value. Ordinary byte vectors use repeated numbers |
| `#[xml(flatten)]` | Share the parent tag with a named record's fields |
| `#[xml(text)]`, `#[xml(cdata)]` | Element text or requested CDATA output |
| `#[xml(skip)]`, `read_only`, `write_only` | Exclude a field in both directions, keep input only, or keep output only |

Use `#[xr(...)]` and `#[xw(...)]` for directional overrides. A skipped input
field needs a default. A custom `with` adapter converts logical text, leaving
escaping to the writer. The macro reference includes working examples of
custom scalars, flattening, builders, and open choices.

String attributes and text can use their existing storage. For a custom
`XmlEncodeValue`, the default `borrowed_text()` returns `None` and preserves
the staged codec. Return `Some(&str)` only for infallible text that is
identical to `encode_value` under every encoder setting. The writer still
checks XML characters and escapes the value. Keep validation, `QName`
planning and context-dependent formatting on the default path.

## Choose a boolean spelling

Plain `bool` accepts `true`, `false`, `1` and `0`. It writes words unless
the encoder sets `numeric_booleans(true)`. Use a field setting when devices
mix formats in one message.

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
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
    }

    let input = r#"<Status ready="1"><active>-2</active><enabled>-2</enabled></Status>"#;
    let status = xml::from_str::<Status>(input)?;
    assert!(status.ready && status.active && status.enabled == Some(true));
    assert_eq!(status.to_xml()?,
        r#"<Status ready="1"><active>1</active><enabled>true</enabled></Status>"#);
    Ok(())
}
```

`Numeric` accepts only `0` and `1`. `Text` accepts only lowercase `false` and
`true`. `NonZero` accepts a decimal integer with an optional sign and emits
`0` or `1`. Leading zeros are allowed in this mode. All modes trim XML
whitespace. Use an integer field if you need to retain the magnitude.

Use `#[xr(boolean = Boolean::NonZero)]` to change only input or
`#[xw(boolean = Boolean::Numeric)]` to force digit output while retaining
standard input. Explicit field output wins over encoder preferences.
The representation applies per item in repeated children and lists.
Preserved capture keeps unchanged symmetric spellings and regenerates
directional mappings. Exact replay keeps the original document.

## Check protocol rules and build negative fixtures

Decoding checks XML syntax, configured limits and the requested field types.
A document can meet all three requirements and still report an inconsistent
record count. Add a protocol check to the model that owns the rule.

```rust
use xml::{xml, Document, EncodeError, Encoder};

#[xml(validate = check)]
struct Batch {
    #[xml(attribute)]
    count: usize,

    item: Vec<String>,
}

fn check(batch: &Batch) -> Result<(), &'static str> {
    if batch.count != batch.item.len() {
        return Err("count mismatch");
    }
    Ok(())
}

let mut batch = Batch::decode_exact(br#"<Batch count="1"><item>A &amp; B</item></Batch>"#)?;
batch.validate()?;
let valid = batch.to_bytes()?;
assert!(Document::parse(&valid).is_ok());

// Inspect an inconsistent protocol value before deciding whether to accept it.
batch.count = 2;
assert!(!batch.is_valid());
assert_eq!(batch.to_bytes(), Err(EncodeError::Validation("count mismatch")));
let fixture = Encoder::new().as_specified().to_vec(&batch)?;
let received = Batch::decode_exact(&fixture)?;
assert_eq!(received.validate(), Err("count mismatch"));
assert_eq!(received.item, ["A & B"]);

// To test malformed XML, edit a separate byte buffer after encoding.
let mut truncated = fixture;
truncated.pop();
assert!(Document::parse(&truncated).is_err());
# Ok::<(), Box<dyn std::error::Error>>(())
```

The hook takes `&Self` and returns `Result<(), &'static str>`. Both
`validate()` and `is_valid()` rerun that model's hook. A parent check can
explicitly call a child's check when validating a received tree. Builders
assemble values. Typed encoding checks annotated models as it visits them,
including flattened fields, text enums and preserved scalar spellings.
Skipped fields do not run their own hooks. Use `encode_into` to roll back
the destination on error.

Keep `as_specified()` on a dedicated fixture encoder. It bypasses these
protocol hooks throughout the message. XML escaping, name and character
checks, scalar conversions and collection bounds still apply. Handwritten
codecs can consult `ElementWriter::protocol_checks` or
`ValueWriter::protocol_checks`. These hooks implement application rules,
not XML Schema validation.

`Fidelity::Exact` returns the original document bytes without visiting the
model, even if protocol checks would reject it. Use `into_inner()` and
encode the model for checked output. Exact capture still requires well-formed
XML. Keep malformed bytes separately if they must be retained for diagnosis.

## Choose what to keep

The default decoder validates and ignores unknown attributes and children.
Choose `Deny` for a closed contract. Choose `Preserve` and `capture_exact` for
an extension index attached to the original owners. Fidelity controls spelling
independently of the unknown-name policy.

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use xml::{ExtensionPolicy, Fidelity, Name, xml};

    #[xml]
    struct Counter {
        #[xml(attribute)]
        id: u32,
    }

    let wire = br#"<Counter id='007' xmlns:v='urn:vendor'><v:Note>east</v:Note></Counter>"#;
    let captured = Counter::decoder()
        .extensions(ExtensionPolicy::Preserve)
        .fidelity(Fidelity::Exact)
        .max_extensions(16)
        .capture_exact(wire)?;
    assert_eq!(captured.id, 7);
    assert_eq!(captured.extensions()[0].name(), Name::new("urn:vendor", "Note"));
    assert_eq!(captured.as_bytes()?, wire);
    let value = captured.into_inner();
    assert_eq!(value.to_xml()?, r#"<Counter id="7"/>"#);
    Ok(())
}
```

* `Semantic` encodes modeled values in their normal spelling.
* `Preserved` retains modeled spelling, prefixes and ordering where supported.
* `Exact` replays all validated source bytes, including skipped fields and
  ignored extensions. Do not use it for redaction.

Preserved replay follows the output mapping. A read-only field cannot supply
the spelling of a write-only replacement with the same name. A directional
rename regenerates the affected value, including a whole list if an item
changes its label. If a removed or renamed element owns retained extensions,
encoding returns `EncodeError::UnmatchedOwner` to prevent transferring them
to a different field.

A captured value borrows its source. Calling `into_inner()` discards replay
metadata. When transforming a document, explicitly decide which extensions
to model before dropping that metadata.

## Read records before the document ends

Use `records` when one document holds many independent values. Anchor the
path at its root and end at the required container. Each direct child is
matched against the record type's own XML name or enum alternatives.

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use xml::{Decoder, xml};
    const NS: &str = "urn:warehouse:inventory:1";

    #[xml(ns = NS)]
    struct Stock {
        #[xml(attribute)]
        sequence: u32,

        #[xml(name = "Units")]
        units: u32,
    }

    let mut rows = Decoder::default().records::<Stock>()
        .under([(NS, "Inventory")])
        .window_bytes(16 * 1024)
        .build()?;
    let mut staged = 0u64;
    let mut seen = 0;
    for chunk in [
        br#"<Inventory xmlns="urn:warehouse:inventory:1" count="2">"#.as_slice(),
        br#"<Stock sequence="1"><Units>20</Units></Stock><Sto"#,
        br#"ck sequence="2"><Units>7</Units></Stock></Inventory>"#,
    ] {
        rows.receive(chunk)?;
        while let Some(row) = rows.next_owned()? {
            seen += 1;
            if row.sequence != seen {
                return Err("out of order".into());
            }
            staged += u64::from(row.units);
        }
    }
    let summary = rows.finish()?;
    if summary.attribute::<u32>("count")? as usize != summary.records {
        return Err("count mismatch".into());
    }
    assert_eq!(staged, 27);
    Ok(())
}
```

Keep effects provisional until EOF and protocol checks succeed. A missing
container fails even when the path crosses a SOAP Body containing a Fault.
An empty container succeeds with zero records. For a telemetry response
use `.under([(SOAP, "Envelope"), (SOAP, "Body"), (SERVICE, "Report")])`.
Unrelated subtrees still undergo XML validation. Use whole-message decoding
when you need headers, fault details, batch validation or preservation.

Drain after each receive. A chunk must fit alongside any unfinished record.
For variable-width data, read into `rows.receive_buffer(max)?` and commit
the byte count as in the transport loop below. Bound the source to **one**
document. `finish()` reports `Undrained` if a complete record is waiting.
Supply more bytes after `Xml(Incomplete)` or reject a truncated body at EOF.

Set `Limits.bytes` and `Limits.elements` for the entire export. The window
bounds pending input and separately bounds retained names, namespaces and
metadata. A single record or outer token must fit. Parser tables, allocated
capacity and caller-owned values add memory beyond those budgets. See the
30,000-row `large_inventory` example for an end-to-end import.

## Write records into reusable buffers

Use the same path and record type on output. The encoder holds the open
wrapper names and namespace bindings. A successful first append includes
the opening tags. Each later append adds one record. Finish once, even if
the source produced no records.

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;
    use xml::{Encoder, xml};

    const NS: &str = "urn:warehouse:inventory:1";
    #[xml(ns = NS)]
    struct Stock {
        #[xml(attribute)]
        sequence: u32,

        #[xml(name = "Units")]
        units: u32,
    }

    let count = 30_000u32;
    let mut rows = Encoder::new().root_prefix(NS, "w")?
        .records::<Stock>()
        .under([(NS, "Inventory")])
        .window_bytes(16 * 1024)
        .build()?;
    rows.attribute("count", &count)?;
    let mut out = Vec::with_capacity(64 * 1024);
    let mut destination = std::io::sink();
    for sequence in 1..=count {
        let row = Stock { sequence, units: sequence % 100 };
        rows.encode_into(&row, &mut out)?;
        if out.len() >= 64 * 1024 {
            destination.write_all(&out)?;
            out.clear();
        }
    }
    assert_eq!(rows.records(), count as usize);
    rows.finish_into(&mut out)?;
    destination.write_all(&out)?;
    destination.flush()?;
    Ok(())
}
```

For SOAP use `.records::<Reading>().under([(SOAP, "Envelope"),
(SOAP, "Body"), (SERVICE, "Report")])`. Set Report attributes before
the first record. Root bindings from `root_prefix` remain available inside
every record. Use `Writer` or a complete envelope model for sibling headers
or attributes on outer wrappers.

Each returned encoding error leaves the destination and counters unchanged.
You can fix a rejected value and try again. After an append succeeds, a
short transport write must resume at the unsent byte offset. Re-encoding
would duplicate the record. Abort the transport if cancellation leaves
the sent length unknown. Stage the document externally for atomic delivery.

The byte window defaults to 8 MiB and applies separately to the opener,
each record including its indentation, and the closing tags. An empty
document must fit in one window. The first append can use two windows.
Flush the caller's buffer independently. `rows.bytes()` counts XML appended
across all buffers. Scalar conversion scratch and allocator overhead are
additional. The encoder runs each record's protocol checks by default.
The application checks counts and other invariants of the enclosing batch.

## Receive a stream

For a complete HTTP body use `decode_exact`. For concatenated messages drain
after each receive, including when a single chunk contains several frames.

```rust
fn main() -> Result<(), xml::DecodeError> {
    use xml::{Decoder, Limits, xml};
    #[xml]
    struct Notice {
        #[xml(attribute)]
        sequence: u32,
        #[xml(text)]
        message: String,
    }
    let decoder = Decoder::builder().limits(Limits {
        bytes: 65536, depth: 12, text: 8192, ..Limits::default()
    }).build()?;
    let mut stream = decoder.stream();
    let mut messages = Vec::new();
    let bytes = b"<Notice sequence='1'>A &amp; B</Notice><Notice sequence='2'>OK</Notice>";
    for chunk in bytes.chunks(11) {
        stream.receive(chunk)?;
        while let Some(notice) = stream.next_owned::<Notice>()? {
            messages.push((notice.sequence, notice.message));
        }
    }
    stream.finish()?;
    assert_eq!(messages, [(1, "A & B".into()), (2, "OK".into())]);
    Ok(())
}
```

If you already have a byte slice, use `receive` as above. For a blocking
`TcpStream` carrying consecutive XML frames, read directly into the decoder.
This avoids copying each read from a separate application buffer. The same
loop works with an in-memory reader for tests.

```rust
use std::io::{ErrorKind, Read};
use xml::{Decoder, xml};

#[xml]
struct Notice(String);

fn drain(mut input: impl Read, mut handle: impl FnMut(String))
    -> Result<(), Box<dyn std::error::Error>>
{
    let mut stream = Decoder::default().stream();
    loop {
        let mut buffer = stream.receive_buffer(8192)?;
        let n = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        buffer.commit(n)?;
        while let Some(Notice(text)) = stream.next_owned::<Notice>()? {
            handle(text);
        }
    }
    stream.finish()?;
    Ok(())
}

let mut messages = Vec::new();
drain(&b"<Notice>ready</Notice><Notice>done</Notice>"[..], |s| messages.push(s))?;
assert_eq!(messages, ["ready", "done"]);
# Ok::<(), Box<dyn std::error::Error>>(())
```

The offered slice may be shorter than requested and may contain old bytes.
Commit exactly the returned count. Dropping the buffer discards the write.
For nonblocking reads, keep the stream across `WouldBlock` and retry when
readable. A zero request or a full byte budget returns `ErrorKind::Limit`
before the read, so an empty slice cannot masquerade as EOF.

A frame ends immediately after its root. Intervening bytes belong to the next
frame. Use complete-document decoding for epilog comments or processing
instructions. `finish()` accepts trailing XML whitespace and reports undrained
or truncated frames. A rejected receive adds no bytes.

### Known lengths and model dispatch

When the enclosing protocol supplies the exact XML body size, pass that byte
count to `next_exact` on each attempt. Include any epilog. Keep track of the
expected length yourself and report a short read if transport EOF arrives
while waiting. `finish()` checks XML framing only. A TCP read count alone
does not establish a document boundary.

For consecutive XML roots, `try_next` consumes a successful match immediately.
A model error on valid XML leaves the frame available. Retry only errors your
protocol treats as a model mismatch. Use `peek` when you need to inspect a
successful result without advancing.

```rust
use xml::{Decoder, xml};

#[xml]
struct Notice<'a>(&'a str);
#[xml]
struct Heartbeat;

let mut stream = Decoder::default().stream();
let body = b"<Notice>ready</Notice><!--end-->";
stream.receive(&body[..10])?;
assert!(stream.next_exact::<Notice>(body.len())?.is_none());
stream.receive(&body[10..])?;
stream.receive(b"<Heartbeat/>")?;
let notice = stream.next_exact::<Notice>(body.len())?.unwrap();
assert_eq!(notice.0, "ready");
assert!(stream.try_next::<Notice>().is_err());
assert!(stream.try_next::<Heartbeat>()?.is_some());
stream.finish()?;
# Ok::<(), xml::DecodeError>(())
```

Malformed XML is terminal. Model errors are also terminal for `next_exact`,
`next_owned` and `next_borrowed`. Zero and over-budget lengths return a
recoverable limit error before decoding.

The default input budget is 8 MiB, with 64 open elements, 128 attributes per
tag including namespace declarations, 100,000 elements and 1 MiB per text
or CDATA event. The stream byte budget covers **all unread bytes**. Bound
incoming chunks as well as individual messages. Repeated small events can
form a larger logical text value. Use field limits and application checks
for domain constraints.

For diagnostics, build a decoder and call `decode_located` to get the error
kind, byte offset and modeled path. For indexed lookup, `Document::parse`
validates the whole input and `child((uri, local))` finds the first match.
Use `children_named` when multiplicity matters. Use `Reader::next_event` for
ordered mixed content and drain to the end to validate the suffix.
