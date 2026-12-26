# XML for Rust protocol types

Define one Rust model for reading and writing UTF-8 XML. The codec matches
expanded names, so a SOAP sender can change prefixes without changing your
model. It also supports indexed documents, pull events and bounded incremental
framing. The runtime uses `no_std` with `alloc` and forbids unsafe code.

**Start with the [usage guide](GUIDE.md)** for a typed inventory, a generic
SOAP envelope, preservation policies and a receive loop. Its Rust examples
are part of the crate's doctests.

## Use the crate

This workspace crate is unpublished. From a sibling checkout, adjust the path
to point to this directory.

```toml
[dependencies]
xml = { path = "../rsl/codecs/xml" }
```

The default `derive` feature includes the `xml` attribute macro and binary
field helpers. Set `default-features = false` for the runtime with handwritten
codecs. A device build still needs an allocator. Use Rust 1.100 or later.

Enable `features = ["std"]` for blocking `xml::from_reader`, `xml::to_writer`
and `Stream::read_next`. See [byte buffers and blocking I/O](GUIDE.md#byte-buffers-and-blocking-io).

Enable `features = ["tokio"]` for [async readers, writers and streams](GUIDE.md#asynchronous-io-with-tokio). This also enables `std`.

## Run a complete example

Run these commands from the workspace root. All inputs are local.

| Command | What to inspect |
| --- | --- |
| `cargo run --release -p xml --example large_inventory` | [30,000 warehouse rows](examples/large_inventory.rs) through pull events, indexed lookup, incremental decoding and encoding, and a length-delimited stream, with protocol checks and deliberate errors |
| `cargo run -p xml --example soap_request` | [Two ONVIF commands](examples/soap_request.rs) using one generic body and root prefix policy |
| `cargo run -p xml --example soap_response` | [Indexed response lookup](examples/soap_response.rs) by URI and local name |
| `cargo run -p xml --example soap_stream` | [Telemetry reports and SOAP faults](examples/soap_stream.rs) arriving in 37-byte chunks |
| `cargo run -p xml --no-default-features --example webdav` | [WebDAV property groups](examples/webdav.rs) converted to a sync manifest with the low-level writer |

The telemetry service is illustrative. Compare the [wire report](examples/telemetry/report.xml)
and [fault](examples/telemetry/fault.xml) with the [Rust model](examples/telemetry/mod.rs).
The vendor shadows a prefix for a single reading. The following sibling
must resolve it back to the service. [The integration test](tests/telemetry.rs)
checks every split across both frames, including splits inside Unicode,
references and markup.

## Choose an entry point

| Need | Start with |
| --- | --- |
| Known message in a complete body | `T::decode_exact` and `Encoder::encode_into` |
| Unrecognized children or original bytes | `T::decoder().extensions(...).fidelity(...).capture_exact(input)` |
| One root followed by unread data | `T::decode_prefix` |
| Repeated records inside one large document | `decoder.records::<Stock>().under([(NS, "Inventory")]).build()?` |
| Append records to a large document | `encoder.records::<Stock>().under([(NS, "Inventory")]).build()?` |
| Partial transport reads | `stream.receive_buffer(max)?` for direct reads or `stream.receive(chunk)?` for existing bytes |
| Transport supplies an XML byte count | `stream.next_exact::<Message>(len)?` |
| Consume on match, retry another model on error | `stream.try_next::<Message>()` |
| Query a few values after validating the document | `Document::parse` |
| Dispatch a complete root with caller state and scoped attributes | `Reader::visit_root` and `ElementReader::claim_attributes` |
| Mixed content or a custom transformation | `Reader::next_event` and `Writer` |
| A domain-specific scalar | `XmlDecodeValue` and `XmlEncodeValue` |

XML 1.0 input must be UTF-8. DTDs, external entities and alternate encodings
are unsupported. The codec does not validate schemas, bind HTTP, verify
signatures or canonicalize documents. For SOAP 1.2 document/literal replies,
the [SOAP receiver](../../protocols/application/soap/README.md) processes
mandatory headers and faults before returning a typed response. Apply
service-specific rules with `Reply::checked` before committing records.

## Review and verify

- [Design and runtime contracts](DESIGN.md) cover mapping precedence, extension ownership and replay.
- [Interoperability tests](tests/interoperability.rs) include Atom, WebDAV, WordprocessingML, SVG, RSS, SOAP and database exports.
- [Benchmark instructions](BENCHMARKS.md) cover comparable builds, realistic fixtures and interpretation.

```sh
cargo test --locked -p xml -p xml-macros
cargo test --locked -p xml --no-default-features
cargo doc --locked --no-deps -p xml -p xml-macros
```

## Large inputs

The [inventory example](examples/large_inventory.rs) generates a 3 MB export
locally. Pull events borrow a complete input slice. Drain the reader through
EOF to check the suffix. An indexed document retains nodes for queries.
For [incremental records](GUIDE.md#read-records-before-the-document-ends),
drain owned values as they arrive and check the final container metadata
before committing. For [incremental output](GUIDE.md#write-records-into-reusable-buffers),
append rows with `encode_into` and close the document with `finish_into`.
A message stream buffers the current frame before typed decoding.
If the transport supplies the exact length, `next_exact` avoids a framing pass.
Use `root_prefix` for shared namespaces used throughout a batch.

Set `Limits` for the expected byte size, element count, depth, attribute
count and longest text event. Default limits include 8 MiB and 100,000
elements per document. A row with two child elements consumes three entries
in that budget. The [validation guide](GUIDE.md#check-protocol-rules-and-build-negative-fixtures)
explains checked output, protocol exceptions and malformed XML fixtures.
