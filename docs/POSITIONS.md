# DNS builder and compression plan

The DNS builder and compression checkpoints are implemented. The scope covers the DNS crate and its optional resolver client.

```rust
let owner = Name::builder().pointer(CompressionPointer::builder(12).build()?);
let message = Message::builder()
    .header(header)
    .questions(vec![question])
    .answers(vec![answer])
    .pointer_name(NameSlot::Answer(0), owner)?
    .build()?;
message.validate()?;
```

Here the first question begins at byte 12. The message builder resolves the answer owner against the question in the actual output layout.

## Builder contract

| Method | Guarantee |
| --- | --- |
| `build()` | Resolves required fields and defaults, checks wire representation, and validates locally knowable semantics. A message also validates its children, counts, lengths and pointer targets. |
| `build_as_specified()` | Preserves explicit field choices and checks wire representation. A standalone name returns an `EncodedName` so it can carry an unresolved suffix. A complete `Message` contains resolved names, so its pointer offsets must still identify a suffix. |
| `validate()` | Rechecks the current value, including changes made through public fields. |

## Completed checkpoints

1. **Record construction.** Both record builder entry points share required-field resolution, defaults, normalization, and validation. The default rejects type and length mismatches. Structural construction preserves explicitly supplied values.
2. **Labels and names.** Literal labels accept 1–63 octets, including non-UTF-8 data. A terminal pointer carries a 14-bit message-relative offset. `Name::labels()`, equality, hashing, and `byte_len()` use expanded octets. `encoded_name()` exposes the source spelling. The two representations have distinct byte lengths.
3. **Compression policy.** Labels, names, and messages use `CompressionPolicy`. `Allow` permits automatic suffix substitution. `LiteralOnly` writes literals that later names may target. `Never` also protects those labels from future references. A more restrictive parent or interior label constrains every affected suffix. Fixed builder choices reject incompatible validated builds at compile time. Runtime choices produce typed errors.
4. **Pointer resolution.** `build_in(&message)` and `resolve_in(&message)` resolve a standalone spelling in a known layout. A message builder can bind a spelling directly to a question, record owner, or structured RDATA name. Resolution follows wire order, including the two names inside SOA. Explicit targets must identify an eligible prior boundary with the expected suffix. Encoding rechecks these targets after edits. Ordinary decoded pointers retain their source spelling and are laid out afresh on output.
5. **DNS-wide adoption.** The two builder methods cover labels, pointers, names, header state, headers, questions, records, MX, SOA, and messages. bitsandbytes assembles the fields and supports typed validation in `build()`. The protocols layer owns `build_as_specified()`. DNS supplies representation checks and its error type. Pinned section counts are checked at message scope. Record lengths follow the actual emitted spelling when a valid pointer expands. Opaque payload bytes are preserved.
6. **Verification.** The DNS suite includes compile-fail examples in both setter orders, policy-composition tests, stale targets, rollback after failed writes, compressed and expanded golden bytes, and nested builder tests. The query and compression examples exercise the public construction paths.

## Compatibility

Use `Label::literal(bytes)` and `Label::pointer(target)` to construct labels with default permission. Matching the public enum now uses named fields, including `policy`. Direct `Message` literals need a `compression` field. `Message::builder()`, `query()`, and `assemble()` default to `Allow`, and `to_bytes()` still writes expanded names. The field builders return `DnsError`, preserving the original `BuilderError` for a missing field.

# XML API positions

| Position | Confidence | Revisions | Evidence |
| --- | --- | --- | --- |
| The field normally names the element. A wrapped field names the wrapper and the nested value names the payload. | Firm | 1 | [Generic SOAP envelope](../codecs/xml/DESIGN.md#typed-operation) |
| Decode returns the domain type. Capture returns metadata for the whole document, including nested extensions. | Working | 1 | [Vendor reply and retention policies](../codecs/xml/DESIGN.md#runtime-and-policy) |
| Root namespace declarations are opt-in per binding through `Encoder::root_prefix`. Existing `prefix` placement stays local. | Firm | 1 | [Root namespace declarations](../codecs/xml/DESIGN.md#root-namespace-declarations) |
| `QName` owns the local name and shares the namespace URI per binding. Messages support `next_owned` without input lifetimes. | Firm | 2 | [SOAP fault and xsi:type](../codecs/xml/DESIGN.md#namespace-aware-qname-scalars) |
| `#[xml(validate = check)]` accepts a model check returning `Result<(), &'static str>`. Expose `validate()` and `is_valid()`, check annotated models on ordinary typed encoding, and allow `Encoder::new().as_specified()` to skip protocol checks. Decoding keeps representable values. Keep malformed bytes outside the XML reader and writer, with explicit byte edits after encoding. | Firm | 1 | [bitsandbytes validation](../codecs/bitsandbytes/bnb/src/guide/dual_use.rs) |
| `Decoder::records::<T>().under(path)` selects direct records in one required container. Owned records are provisional until `finish()` checks the document and returns container metadata. | Firm | 1 | [Incremental typed records](../codecs/xml/DESIGN.md#incremental-typed-records) |
| `Encoder::records::<T>().under(path)` appends complete records to caller-owned buffers with `encode_into`. Each call rolls back on error. `finish_into` closes the document. | Firm | 1 | [Incremental typed record encoding](../codecs/xml/DESIGN.md#incremental-typed-record-encoding) |
| `#[xml(boolean = Boolean::NonZero)]` opts into signed decimal input and 0/1 output. `Numeric` and `Text` select strict spellings. Directional overrides win and unannotated booleans stay unchanged. | Firm | 2 | [Field-level booleans](../codecs/xml/DESIGN.md#field-level-booleans) |
| Opt-in `std` adapters separate finite documents from persistent streams and retain direct vector encoding. | Firm | 1 | [Blocking readers and writers](../codecs/xml/DESIGN.md#blocking-readers-and-writers) |
| Optional `tokio` adds `xml::from_async_reader`, `xml::to_async_writer` and `read_next_async` on streams. Framed reads retain progress, record callers finish explicitly, and resumable writes keep a caller-owned suffix. | Firm | 2 | [Native asynchronous I/O](../codecs/xml/DESIGN.md#native-asynchronous-io) |

# SOAP reply API positions

| Position | Confidence | Revisions | Evidence |
| --- | --- | --- | --- |
| `soap::decode::<Report>(wire)?` returns `Reply::Success(Report)` or `Reply::Fault(Fault)` after one complete SOAP 1.2 reply. `.checked(Report::validate)?` checks only success before commit. | Firm | 1 | [Response boundary](../protocols/application/soap/DESIGN.md#3-response-boundary) |
| `Receiver::new().role(uri).decode_with::<Report, Trace>(wire, check)?` checks targeted typed headers. Unsupported mandatory blocks prevent body dispatch. No public intermediate states. | Firm | 1 | [Targeted headers](../protocols/application/soap/DESIGN.md#2-targeted-header-blocks) |

# BTF layout study

| Position | Confidence | Revisions | Evidence |
| --- | --- | --- | --- |
| Resolve each struct once with `unique_struct`. Query `member` and `size_bytes` on that view and request `byte_offset()` explicitly. | Working | 1 | [Prototype lookup](btf-study.md#prototype-lookup) |
| Keep the standalone borrowed BTF reader as an unpublished codec. Require a unique match and an ordinary byte-aligned member for byte lookup. Keep loading and CO-RE relocation separate. | Working | 1 | [Prototype results](btf-study.md#prototype-results) |
| Resolve ordinary integers and enum representations explicitly into owned `Field<T>` values. The caller groups fields into a layout and supplies samples from the matching ABI. | Working | 1 | [Typed fields](btf-study.md#typed-fields) |
| Keep source-local function IDs, typedef IDs and data-section variable types in the borrowed codec. Resolve ELF addresses and interpret map declarations in the consuming loader. | Working | 1 | [Object declarations](../codecs/btf/README.md#object-declarations) |

# eBPF toolkit

| Position | Confidence | Revisions | Evidence |
| --- | --- | --- | --- |
| Keep object inspection and linking independent of Linux. Instantiate typed maps from the checked plan and verify programs individually. | Working | 1 | [Object and link lifetimes](../observability/ebpf/DESIGN.md#from-bytes-to-a-link) |
| Build kernel producers in a separate core-only package. Replay events through the production reader on the host and exercise the live verifier and attachments inside a disposable VM. | Working | 1 | [Rust observer and kernel tests](../observability/ebpf/README.md#verification) |
| Offer both host and kernel event pairing. Measure total loop time, loss and ring traffic together for the target workload. | Working | 1 | [Paired latency runs](../observability/ebpf/benches/README.md#guest-results) |

# Media codecs

| Position | Confidence | Revisions | Evidence |
| --- | --- | --- | --- |
| Own the codec in Rust. The encoder takes decoded pictures, supplies the track setup up front and writes each complete sample into a caller-owned buffer. Container framing and file I/O stay with the caller. | Working | 1 | [H.264 encoder tests](../media/codecs/h264/tests/it/encoder.rs) and [independent comparisons](../media/codecs/h264/README.md#comparison) |
