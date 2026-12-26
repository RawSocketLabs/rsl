# SOAP 1.2 replies

Contract for an ultimate receiver of one document/literal reply.
The examples below show the driver boundary.

## 1. A service owns its response type

```rust
match soap::decode::<Report>(wire)?.checked(Report::validate)? {
    Reply::Success(report) => store.commit(report.readings),
    Reply::Fault(fault) => handle_fault(fault),
}
```

A caller with a known service operation supplies its `#[xml]` payload type.
A local rejection is an outer `Err`. A well-formed remote fault is a
`Reply::Fault`. Only `Reply::Success` contains application records.
The service opts into its own value checks with `checked`, which calls
the provided validator once on success and passes a fault through unchanged.
This keeps the [XML validation contract](../../../docs/POSITIONS.md#xml-api-positions).

## 2. Targeted header blocks

```rust
let receiver = Receiver::new().role("urn:telemetry");
let reply = receiver.decode_with::<Report, Trace>(wire, |blocks| {
    check_id(blocks, expected_id)
})?.checked(Report::validate)?;
```

The second type selects known blocks by expanded name. It can be a single
XML model or an enum. The check sees the ordered targeted blocks, including
their roles and mandatory flags. It also runs on an empty list so a missing
correlation ID can be rejected. The check must be side-effect free. A later
failure still invalidates the whole reply. Services without handlers reject
every targeted mandatory block.

[SOAP 1.2 Part 1, second edition (27 April 2007), §§2.2–2.6](https://www.w3.org/TR/2007/REC-soap12-part1-20070427/#procsoapmsgs)
defines the order. An ultimate receiver assumes `next`, `ultimateReceiver`
(the default), and configured additional roles. It never assumes `none`.
An unsupported mandatory block takes precedence over interpreting the
body. A fallback enum variant cannot declare understanding. Only qualified
SOAP control attributes on direct header blocks affect targeting.
Check the [namespace requirement for each block](https://www.w3.org/TR/2007/REC-soap12-part1-20070427/#soapheadblock)
before skipping an unrecognized optional block or one targeted elsewhere.
Match role identifiers as absolute URI strings. Reject relative identifiers
in this profile. Resolving them would require the message's XML Base and
transport context under [§6](https://www.w3.org/TR/2007/REC-soap12-part1-20070427/#useofuris).
For example, a relative `next` might resolve to the mandatory receiver role.

Read `mustUnderstand` and `relay` as XML Schema booleans. Both `1` and
`true` require processing when used for `mustUnderstand`. Neither `2` nor
`TRUE` is a valid spelling. A service type that denies unknown attributes
must still accept the control attributes already claimed by SOAP. The
`ElementReader::claim_attributes` predicate follows each delegated subtree.
It exempts only the four expanded SOAP attribute names from unknown-field
handling. Fields explicitly modeled by the service remain available.
An attribute with the right local name in the wrong namespace has no SOAP
meaning. Ignore `role`, `mustUnderstand` and `relay` for targeting on
descendants of a header block, body entries and their descendants.
The separate [encodingStyle rules (§5.1.1)](https://www.w3.org/TR/2007/REC-soap12-part1-20070427/#soapencattr)
apply at every depth. Allow only the explicit SOAP `encoding/none`
marker on application content. Reject an encoding on a structural
container or an unsupported encoding on any payload descendant.

Identify unsupported mandatory blocks across the header before invoking
application code. The typed check processes every targeted block it
recognizes and enforces service rules such as exactly one matching
correlation ID. It runs for remote faults too. A role string identifies
the intended recipient. It never instructs the decoder to contact a URI.

## 3. Response boundary

This is a document/literal reply profile. Require a SOAP 1.2 Envelope
containing an optional Header and exactly one Body in that order.
The service contract narrows
the general [SOAP Body](https://www.w3.org/TR/2007/REC-soap12-part1-20070427/#soapbody)
to one explicit response element. Reserve the expanded name of Fault
before consulting the service model. A foreign namespace cannot match via
`#[xml(other)]`. Reject empty, duplicate and mixed bodies in either order.

Decode a [Fault (§5.4)](https://www.w3.org/TR/2007/REC-soap12-part1-20070427/#soapfault)
with a standard outer code, scoped QName subcodes, language-tagged reasons,
optional Node and Role, and opaque Detail. Keep prefix bindings in scope.
Do not interpret reason text as a machine-readable code. Each Text needs its own
`xml:lang`. The XML namespace schema allows a language tag or an explicit
empty string that clears an inherited language. Accept at most 32 nested
subcodes. Keep a self-contained Detail with namespace declarations in
scope, including when its entries use prefixes inherited from Envelope.
Node and Role use the same absolute URI syntax as header roles. No faulting
node can have acted in the `none` role. The host driver
decides how to act on a remote fault and owns delivery of any local fault
required by the exchange.

The receiver accepts a complete, bounded UTF-8 message. The caller owns
framing, transport completion and the transaction. Return no records until
the body, envelope and document suffix have all passed validation. Never
commit records obtained by separately scanning a still-provisional stream.
Keep XML byte, depth, element, attribute and text limits active even for
skipped content. Bound fault subcode storage and call depth independently
when increasing the XML depth limit.
The [list-only failure cases](../../../codecs/xml/benches/external/RESULTS.md#cases-to-keep-in-driver-tests)
motivate the single result boundary.

## 4. Alternative and scope

A staged `Envelope::parse(wire)?.headers::<Trace>()?.check(check_id)?.body::<Report>()?`
could let routing or asynchronous work intervene between receiving headers and
choosing the operation. It would add intermediate public states and require
the input to outlive them. Keep those stages private for known-operation
drivers with synchronous checks.

Service-specific XSD constraints, WSDL generation, intermediary forwarding,
HTTP actions, attachments and message signing are outside this receiver.
The XML crate continues to expose raw events and the original input for
inspection of messages that the receiver rejects.

## 5. Regression cases

The [report](examples/data/report.xml) and [fault](examples/data/fault.xml)
use the same correlation ID. The report includes two `Trace` blocks with
different namespaces and recipients. The fault rebinds a prefix on its
innermost code. The binding in the detail entry must revert to the original
service namespace.

| Change to the input | Expected result |
| --- | --- |
| Baseline report with the expected role, ID and sequence | One commit with all three readings, including a negative value and a Unicode sensor name |
| Missing, duplicate or incorrect correlation ID | The header check fails before any record reaches storage |
| Target the vendor block at `next`, then at `none` | Reject the first even if the body is invalid. Ignore the second |
| Use a relative role under `xml:base` or remove the namespace of an optional block | Reject before skipping |
| Set a SOAP encoding on Body or a nested measurement | Reject before commit |
| Put an unknown mandatory block after a known one | No header callback, no payload dispatch and no commit |
| Put the same local response name in another namespace | Reject even if the response enum has a fallback |
| Add another response, a fault before or after success, a second Body, or a second root | Reject the whole reply |
| Baseline fault | Return Sender, two subcodes in distinct namespaces, two languages, Node, Role and Detail. Never run the report validator |
| Omit a fault code, use a foreign outer code, omit `xml:lang` or leave a QName prefix unbound | Reject the fault |
| Mismatch the count, truncate a multibyte character or break the last closing tag | No partial commit |
| Exceed an XML limit inside a skipped optional header | Fail within the same document budget |

Use the [W3C SOAP test collection](https://www.w3.org/TR/2007/REC-soap12-testcollection-20070427/)
for individual processing cases. Empty bodies in some generic tests fall
outside this single-response profile. The published T14 request also has
mismatched closing-tag case, so vary the boolean in an otherwise valid
message to isolate lexical validation. The T27 and T28 fault examples use
direct non-whitespace text in Detail. Both
[Part 1 §5.4.5](https://www.w3.org/TR/2007/REC-soap12-part1-20070427/#faultdetailelement)
and the [envelope schema](https://www.w3.org/2003/05/soap-envelope/)
require this text to be inside a detail entry.

## 6. Decoding cost and implementation risk

Keep the original XML namespace scope when dispatching to the service
model. Reconstructing a detached payload from a byte range can lose
prefix declarations on Envelope or Body. A separate full XML scan adds
work proportional to the number of records even when no headers exist.

In an exploratory Rust 1.100 build on 26 December 2026, a full event walk
followed by typed decoding of the [12,000-device comparison input](../../../codecs/xml/benches/external/README.md#compare-like-operations)
took 9.29 ms versus 5.68 ms for typed decoding alone. These are medians
of five round medians on one logical core, with 80 measured calls per
round after 30 warmups. This bulk body measures XML traversal only. It
has multiple devices directly in Body and falls outside the
single-response contract.

A separate scratch build passed per-request context into a root element
scope. It checked the trace ID and report count, rejected a targeted
mandatory vendor block and detected a fault after the last of 12,000
readings. The existing `XmlDecode::xml_decode` method is static, so it
cannot accept the receiver's runtime roles or expected ID directly.
Prefer a scoped visit over duplicating the XML parser. The scope must
check unconsumed children, input limits and the entire suffix even when
the callback has already produced a candidate value. These experiments
inform the design and do not set a production latency budget.

The implementation uses `Reader::visit_root` to keep the original namespace
and input scopes. A second cursor inspects only the header before handing
off to service code. It never visits the body. The profile check uses
literal text markers solely to rule out work. When a processing instruction
or encoding style is possible, XML events distinguish syntax from character
data and resolve namespaces. A legal encoding marker near the front
therefore does not normally force another walk through the records.
See the [reproducible benchmark cases and latency results](BENCHMARKS.md).
