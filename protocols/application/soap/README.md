# Receiving SOAP 1.2 replies

Use `soap` when a driver expects one document/literal response or a SOAP
Fault. It takes a complete UTF-8 envelope and returns one decision. The
runtime uses `no_std` with `alloc` and requires Rust 1.100. This workspace
crate is unpublished. Add a path dependency on `soap` and use the `derive`
feature of the workspace `xml` crate for the examples.

## Start with the response type

Describe the **body entry**. The receiver owns the Envelope, Header, Body
and Fault vocabulary. This example checks the count supplied by the service
before delivering measurements.

```rust
use soap::Reply;
use xml::{ExtensionPolicy, xml};

const SERVICE: &str = "urn:example:telemetry:v1";

#[xml(read_only, ns = SERVICE, extensions = ExtensionPolicy::Deny, validate = Self::check)]
struct Report {
    #[xml(attribute)]
    count: usize,

    #[xml(element)]
    readings: Vec<Reading>,
}

impl Report {
    fn check(&self) -> Result<(), &'static str> {
        if self.count != self.readings.len() {
            return Err("wrong record count");
        }
        Ok(())
    }
}

#[xml(read_only, ns = SERVICE)]
struct Reading {
    #[xml(attribute)]
    sensor: String,

    #[xml(attribute, name = "milliCelsius")]
    temperature: i32,
}

let wire = br#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"
                           xmlns:t="urn:example:telemetry:v1">
  <s:Body>
    <t:Report count="2">
      <t:Reading sensor="roof &amp; east" milliCelsius="-3250"/>
      <t:Reading sensor="rack-1" milliCelsius="22400"/>
    </t:Report>
  </s:Body>
</s:Envelope>"#;

let mut stored = Vec::new();
match soap::decode::<Report>(wire)?.checked(Report::validate)? {
    Reply::Success(report) => stored.extend(report.readings),
    Reply::Fault(fault) => panic!("unexpected remote fault {:?}", fault.code),
}
assert_eq!(stored.len(), 2);
assert_eq!(stored[0].sensor, "roof & east");
assert_eq!(stored[0].temperature, -3250);
# Ok::<(), soap::Error>(())
```

`decode` checks the SOAP profile and XML mapping. `checked` applies your
service validator once on success. It passes a remote fault through so
the driver can decide how to handle it. A local failure such as
`Error::Response("wrong record count")` leaves storage untouched.

## Check request correlation before body dispatch

Suppose a service echoes the request ID in a mandatory Trace header
targeted at `urn:telemetry`. Another Trace with the same local name goes
to a different role. Use the expanded name, effective role, cardinality
and ID together. The check receives recognized blocks in wire order, even
when the set is empty or the service is returning a fault.

```rust
use soap::{Error, FaultCode, Receiver, Reply};
use xml::{ExtensionPolicy, xml};

#[xml(read_only, ns = "urn:example:headers", extensions = ExtensionPolicy::Deny)]
struct Trace {
    #[xml(text)]
    id: String,
}

#[xml(read_only, ns = "urn:example:telemetry:v1")]
struct Report {
    #[xml(attribute)]
    sequence: u64,
}

let receiver = Receiver::new().role("urn:telemetry");
let expected_id = "report-42";
let receive = |wire: &[u8]| {
    receiver.decode_with::<Report, Trace>(wire, |blocks| match blocks {
        [trace] if trace.role == "urn:telemetry"
            && trace.must_understand && trace.value.id == expected_id => Ok(()),
        _ => Err("missing, duplicate or incorrect correlation"),
    })
};

let report = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/data/report.xml"));
let Reply::Success(value) = receive(report)? else { panic!() };
assert_eq!(value.sequence, 42);

let fault = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/data/fault.xml"));
let Reply::Fault(remote) = receive(fault)? else { panic!() };
assert_eq!(remote.code, FaultCode::Sender);
assert_eq!(remote.subcodes[0].name().local, "UnknownSensor");
assert_eq!(remote.reasons[1].lang, "fr");
let detail = xml::Document::parse(remote.detail.as_deref().unwrap())
    .map_err(Error::Xml)?;
assert!(detail.root().child(("urn:example:telemetry:v1", "Rejected")).is_ok());
# Ok::<(), soap::Error>(())
```

An XML enum can declare several known headers or response names.
Only exact matches count. A catch-all variant cannot claim a mandatory
header or accept an unexpected response. An unknown targeted mandatory
block returns `Error::MustUnderstand` before typed headers or the body
are decoded. The callback must implement the semantics of **every**
recognized mandatory block. Keep it and all model decoders free of side
effects. Later XML, body or suffix errors still invalidate the message.

Run `cargo run -p soap --example soap_telemetry` for the complete driver,
including strict payload mapping, count and sequence checks, a delayed
response and a multilingual fault. It commits the entire batch once.

## Receiver boundaries

- The caller owns transport framing and completion. Supply only one
  complete message. For example, finish HTTP decoding and check the
  response metadata before committing the result. A well-formed SOAP
  fault may arrive with an HTTP error status.
- The receiver assumes `next`, `ultimateReceiver` and any additional
  roles configured with `role`. It never assumes `none`. This profile
  requires absolute URIs for header roles and fault Node and Role.
  No URI is dereferenced. The receiver never forwards messages.
- Use `Receiver::new().limits(xml::Limits { bytes: 256 * 1024,
  ..xml::Limits::default() })` to bound a message. Skipped blocks count.
  Typed results may borrow the input. Owned collections still occupy
  memory proportional to their decoded contents.
- The [SOAP 1.2 processing model](https://www.w3.org/TR/2007/REC-soap12-part1-20070427/#procsoapmsgs)
  is narrowed to one explicit response or a single Fault. This profile
  rejects DTDs, processing instructions, comments outside the envelope,
  SOAP 1.1 and SOAP data encodings. An explicit `encoding/none` marker
  on application content is allowed.
- A fault retains up to 32 nested `QName` subcodes, language-tagged reasons
  and a self-contained, opaque Detail element. Use expanded codes to
  choose actions. Reason text is for people.
- This is a receiving profile. It does not generate WSDL bindings, run
  XSD validation, authenticate messages or resolve attachments. Use
  `xml::Reader` on the original bytes to inspect a rejected envelope.
  Keep provisional records from a separate incremental XML pass out of
  storage until the complete exchange has succeeded.
