# Serialization, schemas and contracts

Living design record · 2027-01-01

**Implementation status.** The eight phases in the [build brief](BUILD.md)
have in-repo implementations on the serialization PR stack through
[the final implementation PR](https://github.com/RawSocketLabs/rsl/pull/588).
The test publisher is the only consumer. There is no production migration,
crate release or external registry. Earlier probes and proposed syntax below
remain design history. The implementation notes here take precedence when
checking what currently runs.

### Implemented behavior

- **Phases 1–3.** Separate codec, schema and contract crates and their derives
  share a host helper. The logical graph interns concrete uses before their
  children. JSON mappings are optional. Contract markers export the graph
  and selected representations.
- **Phases 4–5.** The host CLI checks immutable Git history in both directions
  for every explicitly supported release. Format 1 retains its original bytes.
  Format 2 tracks graphs, concrete aliases and shared owners. Comparison uses
  ordered node pairs plus the reader's padding policy. The retirement ledger
  reserves shared IDs independently of the support list.
- **Phase 6.** JSON handles presence, defaults, conversions, bounds, arrays,
  byte strings, adjacent enums, borrowing and read-only capture. The Status
  fixture retains unknown envelopes. Label demonstrates caller scratch.
  Conversion causes implement `Error + Send + Sync + 'static`. Generated
  constructors live in schema. The enum pilot supports concrete types,
  single-value payloads and named payloads. Use a separate payload record
  for field overrides.
- **Phase 7.** Slice output stages before committing. The std writer may leave
  partial output. Buffered reads retain scan state, use one byte of lookahead
  and drain through `end_input()`. The Status marker exercises a 96 KiB
  published input capacity. Other local limits remain operational settings.
- **Phase 8.** XML exposes attribute and child locations to a following
  `Schema` derive. An opt-in `counted` adapter observes a bnb temporary
  count before the binary macro removes it. These are separate inspection
  pilots. The contract checker has no XML or bnb compatibility rules.

**Verification scope.** The final focused run passed 422 tests with default
features and 441 with all features, including XML. The contract CLI checked
11 publications. Rust 1.85 covered the CLI and its runtime dependencies.
The fixture library compiled for `thumbv7em-none-eabi`. These checks establish
functional behavior. Release fuzzing, comparative benchmarks and production
resource budgets remain separate work.

## What an author declares

```rust,ignore
#[derive(Schema)]
struct Event<T> {
    #[field(id = 1)]
    id: u64,

    #[field(id = 2)]
    payload: T,
}

#[contract(version = 2)]
pub type BatchEvent = Event<Batch>;

#[contract(version = 1)]
pub type AlertEvent = Event<Alert>;
```

Declare field IDs once on the generic definition. Every use of `Event<T>` shares
ID 2 for `payload`. Published aliases cannot override it, even when they have
independent versions and compatibility histories.

| Declaration | Promise |
| --- | --- |
| `#[codec(json, msgpack)]` | Generate readers and writers for the selected formats. Schema inspection is opt-in. |
| `#[derive(Schema)]` | Describe logical fields and types. Report every participating codec's mapping, or an empty list without codecs. |
| `#[contract(version = 1)]` | Supply schema metadata automatically and enforce compatibility from the first release. Without codecs, check logical fields and units and explicitly report no wire coverage. |

**Direction.** Explore first-party codecs with explicit format selection and no Serde
requirement. Keep `bnb` and XML independently usable. Share compile-time analysis where
it saves repeated work. Conversion and validation belong in the design, with domain
constructors retaining their invariants. Start with separate public crates for codecs,
schemas and contracts. Each re-exports its own procedural macros. New codecs use
format-specific runtime traits. The future of existing Serde integrations remains open.

## Repository evidence

| Existing behavior | Consequence for the design |
| --- | --- |
| [bnb's Heartbeat test](../../codecs/bitsandbytes/bnb/tests/serde_compat.rs) gives a plain type independent JSON and binary encodings. [Enum dispatch](../../codecs/bitsandbytes/bnb/tests/bin_enum.rs) can use a caller-supplied tag. | Preserve independent mappings. A binary selector need not occupy any bytes in the message. |
| [XML](../../codecs/xml/DESIGN.md) distinguishes expanded names, attributes, children and replay policies. [Nullable](../../codecs/xml/src/lexical.rs) distinguishes explicit nil from absence. | Record XML semantics alongside the logical type. A field list alone cannot reconstruct them. |
| [RFUS](../../types/rfus/src/serde_impl.rs) accepts unit strings and numbers and emits integers. [Its constructors](../../types/rfus/src/types.rs) enforce range order and nonempty lists. | Describe accepted inputs separately from emitted outputs. Use RFUS as a test case, without basing the entire design on it. |
| [Media reports](../../media/cli/src/report.rs) separate CLI output from domain types. [DER](../../pki/asn1/src/lib.rs) preserves original signed bytes and enforces canonical encoding. | Allow separate wire types. Distinguish exact replay, deterministic output and format-defined canonicalization. |

## Schema decisions

- Preserve newtype identity and the inner type, e.g. `UserId → u64`. Permit
  `#[schema(transparent)]` on the type or a field. Schema transparency, codec
  transparency and Rust's `#[repr(transparent)]` are independent.
- Preserve one generic definition for `Event<T>`. Resolve `Event<Batch>` and
  `Event<Alert>` on demand. A shared definition change triggers checks for every
  affected published instance. Each instance has its own version and history.
- A tool inspecting an XML attribute sees both `id: u32` and the attribute mapping.
  Binary mappings should expose the actual layout, including contextual information.
  The metadata exchange between macros remains open.

### Reusing a domain conversion

**Decision.** On a copyable `UserId`, declare `#[codec(via = u64)]` once.
Each selected codec reads its own representation of a `u64` and calls
`UserId::try_from(n)`. Zero parses as an integer but fails domain validation.
To write from `&UserId`, copy the value into `u64::from(*id)` and use the
format's integer writer. The schema retains `UserId` by default and reports
the integer mapping. This needs no hand-written codec per format.

**Decision.** Declare `#[schema(min = 1)]` on `UserId` alongside `#[codec(via = u64)]`.
Published contracts record the inclusive minimum. CI compares the declared bound
against every supported release and runs conversion tests. For this rule,
`UserId::try_from(0)` must fail and `1` must round-trip. A schema tool cannot
infer the bound from arbitrary Rust or prove agreement from examples alone.

When the bound describes both accepted and emitted values, either change can
break compatibility with v1. Raising the minimum to 10 rejects an old writer's
7. Lowering it to 0 permits a new writer to emit 0, which v1 rejects.

**Exploration — runtime validation.** In a standalone Rust probe using
`NonZeroU64::try_from`, a minimum of 1 checked before conversion changed the
error for zero from a domain error to a bound error. A minimum of 10 rejected
7 even though direct construction succeeded. A minimum of 0 still could not
make the constructor accept zero. These were hand-written checks, not macro
output or a performance measurement.

**Decision.** For simple newtypes, opt in with `#[derive(TryFrom)]`.
On `UserId(u64)`, the derive uses `#[schema(min = 1)]` to generate
`TryFrom<u64> for UserId`. Neither schema inspection nor contract publication
generates this implementation implicitly.

For handwritten validation, omit the `TryFrom` derive and keep the declared
bound. Direct callers and decoders use the same conversion. Decoders preserve
the conversion error without repeating the minimum check. Test the conversion
directly against declared boundaries so a codec cannot mask a constructor
that incorrectly accepts zero.

**Open.** A borrowed writer cannot move a non-`Copy` value out of a reference.
Consider `From<&T>` for that case.

### Reporting a failed conversion

**Exploration.** For `{"users":[{"id":0}]}`, the JSON integer is valid.
Conversion to `UserId` fails at `users[0].id` (zero-based byte 16). A generated
conversion can report the inclusive minimum of 1. A handwritten one might
return `IdError::Zero`. By contrast, a quoted `"zero"` where a number is
required fails before conversion. An unfinished value can still need input.

[bnb](../../codecs/bitsandbytes/bnb/src/bitstream/error.rs) keeps a bit offset
and innermost field. Its boxed conversion detail holds a message and optional
tag. [XML](../../codecs/xml/src/decode.rs) can add a byte offset and element
path to its matchable decoder error. Keep those native locations independent.

**Decision.** With allocation available, each new codec exposes one decode
error type across target types. Keep the location on the outer error and box
the original handwritten conversion error on failure. `err.cause::<IdError>()`
returns `Option<&IdError>`. A caller can inspect `IdError::Reserved(42)`
without parsing a message. A different cause type or no cause yields `None`.
This preserves the payload without generating a separate error enum for each
decoded type.

**Open.** Typed downcasting requires a `'static` cause. Decide how to handle
borrowed errors. Inline storage for generated
validation failures remains a recommendation.

#### Allocator support in v1

**Decision.** Target `no_std + alloc` for v1 codec runtimes, following
[bnb](../../codecs/bitsandbytes/bnb/Cargo.toml) and [XML](../../codecs/xml/README.md).
Defer heapless decoding. Caller-provided buffers still control where output
or scratch data goes. They do not guarantee allocation-free execution.
For example, a failed conversion can still box its original error.

**Layout probe.** A standalone `no_std` library used a `usize` byte offset,
an optional static field name and an enum with syntax, minimum (`u64`) and
conversion variants. Rust 1.100.0 emitted these `size_of` constants in LLVM IR
for `thumbv7em-none-eabi` when only the conversion payload changed.

| Conversion payload | Whole error |
| --- | ---: |
| Unit | 32 bytes |
| Optional static string tag | 32 bytes |
| `IdError` with `Zero` and `Reserved(u64)` | 32 bytes |
| Either that `IdError` or a second cause holding 64 bytes | 88 bytes |

These sizes apply to the sketches only. They do not measure stack usage,
binary size or execution time. A fixed error shape bounds the effect of new
causes. Small typed causes can also fit without increasing the size.

**Deferred.** If a heapless consumer emerges, check whether it needs the
42 in `Reserved(42)` or only a static tag such as `user_id.reserved`.

### Inspecting shared and recursive types

Use borrowed handles by default. `batch.field("source")?.ty()` follows the reference
to the type in the same schema. Both kinds of ID below are local to one schema
graph and carry no identity across releases.

- `.id()` identifies the concrete type. A traversal must visit `Event<Batch>` and
  `Event<Alert>` separately to inspect both payloads. Repeated references to
  `Event<Batch>` share the same ID.
- `.definition().id()` identifies the declaration. Both instances share the
  definition ID for `Event<T>`, so a binding generator can emit it once.

For `Batch { children: Vec<Batch> }`, following the element type returns a handle
to the original definition. A tool can detect the cycle without expanding the tree.

```rust,ignore
let schema = Batch::schema();
let batch = schema.root();
let child = batch.field("children")?.ty().element()?;
assert_eq!(child.id(), batch.id());
```

## Contract decisions

### Shared nested types

Only an explicit `#[contract]` gives a nested type its own version and compatibility
history. With `#[derive(Schema)]` alone, each published parent records the nested
definition as it stood at that release. Sharing a type does not require publishing it.

Fields of nested types in published contracts require stable IDs, even when the
nested type has no version of its own. Declare `#[field(id = 1)]` once on `Source.id`.
Every parent uses that assignment. The ID belongs to `Source`, so each parent can
still use ID 1 for a field of its own.

For example, if `BatchEvent` v2 and `AlertEvent` v1 both contain `Source`, narrowing
`Source.id` from `u64` to `u32` breaks both readers for an old ID of 4,294,967,296.
CI checks both parents. If `Source` is also published, CI checks its own history too.

### Identity and history

- An annotated alias defaults to its alias name. To rename the Rust alias while keeping
  its identity, use `#[contract(name = "BatchEvent", version = 2)]` on `BatchReceived`.
  Distinct contracts with colliding names need distinct explicit names.
- Multiple aliases may publish the same concrete Rust type. For example, `BatchEvent`
  and `ArchivedBatch` can both alias `Event<Batch>`. Callers explicitly select
  `BatchEventContract` or `ArchivedBatchContract` because the value's Rust type
  cannot distinguish the aliases. Each descriptor identifies a separate version
  history. A shared field change triggers checks against both histories.
- Assign stable numeric `#[field(id = 1)]` and `#[variant(id = 3)]` attributes in Rust.
  IDs are independent of Rust names, discriminants, JSON keys, XML names and binary tags.
  A renamed variant can retain ID 3 and still break JSON readers by changing its tag.
- Write IDs manually or run `contract assign` to fill gaps. If `Count` (3) disappears
  and unnumbered `Paused` appears, stop for that enum. The author keeps 3 for a rename
  or supplies a fresh ID for a replacement. Apply the same rule to struct fields.
- Permanently reserve retired IDs within the original struct or enum. Retiring a release
  ends compatibility obligations for that release, never its identity history.

### Format coverage per alias

**Preferred default.** Each published alias covers every codec declared on its
underlying type. An alias can explicitly exclude formats from its guarantee.
The exclusion leaves the codec available and other aliases' guarantees unchanged.

For example, if `Event<Batch>` declares JSON and MessagePack, `BatchEvent` covers
both by default. `ArchivedBatch` can exclude JSON and guarantee only MessagePack.
Both contracts still check the logical schema. The exclusion syntax is provisional.

CI rejects any loss of coverage promised by a supported release of the same contract.
If v1 guarantees JSON, v2 cannot use `exclude(json)` or drop the JSON codec while
v1 remains supported. If several releases guarantee JSON, all of them must explicitly
retire through review before the contract can drop JSON. Formats cannot retire
independently of the releases that promised them.

### What CI must compare

For **every supported release**, check both directions for each covered representation.
The new reader must accept the old writer's output and the old reader must accept the
new writer's output. Check meaning as well as shape, including declared units and
defaults. Removing a required JSON key such as `id` fails even if its numeric ID survives.
For resource limits, enforce only explicit guarantees and report gaps in coverage.

For example, v1 omits `source`, v2 accepts its absence but always writes it, and v3
requires it. A check against v2 alone misses the v1 failure. Block v3 until v1 is
explicitly retired through a reviewed policy change. No automatic rolling window.

### Contract snapshots in Git

**Decision.** Keep one immutable generated JSON snapshot per published
contract version. Publishing Event v3 adds `Event/v3.json` and leaves all
earlier snapshots untouched. Review each contract's support list separately.
For example, retiring v1 changes `supported = [1, 2, 3]` to `supported = [2, 3]`.
Keep `Event/v1.json` in Git so retired field and variant IDs stay reserved.

Rust declarations remain authoritative for the candidate. A snapshot freezes
what a release promised. Record the snapshot format version separately from
the contract version. Include the stable contract name, resolved concrete
schema graph, scoped field and variant IDs, units, constraints, covered
representations, reader and writer rules, defaults, forwarding policy and
explicit resource guarantees. Preserve meaningful order such as binary layout.
Use deterministic references within the snapshot. Exclude incidental Rust
paths, spans and process-local IDs from compatibility comparisons.

**Proposed checks.** Regenerate the candidate and check it against any
submitted snapshot. Compare published history with the trusted target branch
before reading the candidate's support policy. Reject missing or rewritten
history. Surface retirements for review even when the candidate also adds a
version. Check both directions against every supported snapshot. Derive
reservations from the full history of each stable owner, including retired
versions. Report the failing direction, field, rule and a witness when known.

**Scratch evidence.** An offline fixture compared hand-authored descriptors
with required keys, emitted keys and missing-value defaults. A latest-only
file lacked v1 and could not establish coverage. Both a combined history
file and separate per-version snapshots reported
`Event v1 writer → v3 reader: missing required JSON key "source"`. The
v2 check alone passed. Adding v3 left prior per-version files unchanged.
Changing the default from 3 to 5 failed the meaning check even though both
writers always emitted the key. A changed JSON key failed both directions.
The fixture excluded Rust field names by construction. Separate assertions
detected a rewritten or deleted release and reuse of an ID after removal
from one enum. This did not exercise Rust extraction or CI integration.

[bnb's release process](../../codecs/bitsandbytes/docs/RELEASING.md) already
distinguishes its public API snapshot from historical changes. Its
[wire fixtures](../../codecs/bitsandbytes/bnb/tests/serde_compat.rs) also
check actual bytes. Keep executable examples alongside semantic comparisons
where metadata cannot establish behavior, especially for custom conversions.

**Proposed for review.** Freeze an explicitly prepared snapshot when it lands
on trunk. Track shared nested definitions by stable owner across aliases.
See the [publication workflow](BUILD.md#publication-and-review). A snapshot
cannot distinguish a rename from an immediate repurposing of an unchanged
ID with identical declared semantics.

### Enums and forwarding

Published enums must explicitly choose an unknown-variant policy. If v2 adds
`Paused(7)`, the v1 reader's policy determines this part of the check.

| V1 declaration | Result for the new variant |
| --- | --- |
| `#[contract(closed)]` | Fail. The reader rejects the tag. |
| `#[unknown] Unknown(RawEvent)` | Pass if the fallback preserves the required content. |
| `#[unknown(discard)] Unknown` | Warn and allow explicit loss. Fail if forwarding is promised. |

JSON forwarding preserves the full value, including extra fields. Key order and
whitespace may change. Byte-for-byte replay requires explicit opt-in. The fallback
type and forwarding attribute syntax remain provisional.

## Representation decisions

### JSON string borrowing

A published JSON reader must accept equivalent escaped and unescaped strings.
For example, both `"A&B"` and `"A\u0026B"` must decode to `A&B`. A reader that
can only borrow a contiguous slice of the original input fails this requirement.

Use `Cow<'a, str>` to borrow when possible and own transformed text, or `String`
to own it unconditionally. A published `&str` field requires a declared decoder
that can unescape into caller-provided scratch storage. Treat loss of escaped
input support as a compatibility failure even if the logical type stays the same.

### JSON field presence

Prefer short field overrides. Compare their resolved behavior in CI.
The following defaults apply to a single option layer.

| Field policy for `Option<T>` | Missing key | Explicit null | Write `None` |
| --- | --- | --- | --- |
| No annotation | `None` | `None` | Omit key |
| `#[json(none = null)]` | `None` | `None` | Write null |
| `#[json(required)]` | Reject | `None` | Write null |
| `#[json(default = 3)]` on `Option<u32>` | `Some(3)` | `None` | Write null |

Allow explicit `none = null` wherever inferred. Reject `none = omit` if omission
would violate requiredness or change `None` into a default value.

For `retries: u32`, `#[json(default = 3)]` accepts a missing key but rejects null.
Add `null_as_default` to accept null. Write the value even when it equals 3 unless
`omit_if_default` is explicit. Changing the default to 5 breaks compatibility because
the same hand-written `{}` now means something different, even if all writers emit 3.

**Decision.** Require `#[json(three_state)]` on a JSON object field such as
`actor: Option<Option<u32>>`. Reject ambiguous nesting without the annotation,
including when an alias or generic argument introduces the second option.

| JSON input and output | Rust value | Example update |
| --- | --- | --- |
| `{}` | `None` | Leave the actor unchanged |
| `{"actor":null}` | `Some(None)` | Clear the actor |
| `{"actor":7}` | `Some(Some(7))` | Set the actor to 7 |

The outer option controls key presence. The inner option controls nullability.
Requiring the key or writing outer `None` as null would lose a state. CI must
check the meaning of null even when both versions accept the same JSON.

### Collections and binary payloads

- Plain `Vec<u8>` is a numeric sequence. Use `#[codec(bytes)]` or an optional binary
  wrapper for opaque data. The wrapper name is open. Preserve borrowing and length
  independently of the representation.
- JSON binary fields read mixed-case hex and emit lowercase hex. For example,
  `"DEadBEEF"` becomes `"deadbeef"`. Use `#[json(base64)]` to opt into Base64.
- Fixed arrays require exactly N elements or decoded bytes. Explicit `#[codec(pad = 0)]`
  allows short inputs, e.g. `[1, 2, 3]` becomes `[1, 2, 3, 0]` for length four.
  Always reject oversized inputs.

### JSON enums

Default to adjacent tagging. `Ready` writes `{"type":"Ready"}`, `Count(7)` writes
`{"type":"Count","data":7}`, and `Moved { x: 3, y: 5 }` writes
`{"type":"Moved","data":{"x":3,"y":5}}`. Other layouts and naming controls remain open.

## Wire decoding and application dispatch

Keep `bnb` statically typed. Protocol definitions select variants from wire bytes
or caller-supplied context. Applications decide how to handle decoded values,
including extensions. No handler registry or registration step is required in
`bnb`.

For example, [rtl_tcp](../../protocols/application/rtltcp/src/command.rs) preserves
an unknown opcode and its parameter. An application can handle a vendor extension
without changing the five-byte command decoder.

```rust,ignore
let command = Command::decode_exact(frame)?;
match command.opcode {
    Opcode::Other(code) => handle_extension(code, command.param),
    _ => handle_known(command),
}
```

### Proposed module entry points

When scratch space runs out, `decode_in` stops immediately and returns
`ScratchTooSmall { needed_at_least }`. The lower bound is the total capacity in
bytes required to get past that point. For example, decoding `"A\u0026B"` into
two bytes of scratch requires at least three bytes for `A&B`. The decoder stops
without scanning the remaining input. Later fields may need more space on retry.

Use explicit functions for each output destination a codec supports. A caller
can tell which buffer or stream contract applies from the function name.

| Example call | Destination |
| --- | --- |
| `bnb::encode_into(&cmd, &mut buffer)` | Reusable `Vec<u8>` |
| `bnb::encode_slice(&cmd, &mut buf[..])` | Fixed-size `&mut [u8]` |
| `bnb::encode_writer(&cmd, &mut stream)` | Output stream |

`encode_into` appends one complete value to the vector. On `Err`, the original
bytes and length are unchanged, even if encoding failed partway through. A vector
holding a two-byte header therefore holds seven bytes after a successful five-byte
command and just the original header on failure. Capacity may grow in either case.
Call `buffer.clear()` first to reuse the allocation for a replacement value.

`encode_slice` leaves every byte of the destination unchanged on any `Err`,
including insufficient capacity and errors discovered late in encoding.
Codecs may use temporary storage to meet this guarantee. For example,
[XML slice encoding](../../codecs/xml/src/encode.rs) stages the complete document
in a vector before copying it into the caller's slice.

`encode_writer` streams directly to the writer. A late encoding error or an I/O
error can leave partial output. To keep encoding errors from reaching the stream,
stage the value with `encode_into` and write the buffer only after encoding succeeds.
The write itself can still fail partway through.

For byte slices, `bnb::decode::<Command>(bytes)` requires one complete message,
matching `Command::decode_exact(bytes)`. Reject trailing whole bytes. For bit-packed
messages, unused bits in the final byte count as padding.

Use `bnb::decode_prefix::<Command>(bytes)` for incremental input. Given two
five-byte commands, exact decoding rejects the extra bytes while prefix decoding
returns the first command and a consumed count of five bytes. On `Incomplete`,
retain the entire partial message and retry when more bytes arrive.

Buffered decoders follow the [bnb BitBuf](../../codecs/bitsandbytes/bnb/src/bitstream/bitbuf.rs)
pattern. While more input can arrive, the default method returns `Ok(None)` without
consuming an incomplete message, `Ok(Some(value))` for one complete message, and
`Err` for malformed input. A separate detailed method reports `Incomplete` with
an optional hint in **additional bytes**. The hint covers the next blocked read.
For example, two more bytes might complete a length field before the decoder
knows how many payload bytes to expect.

For new buffered codecs, call `end_input()` once when no more bytes will arrive.
Keep calling `try_next()` to drain messages, including values completed by EOF
such as a final JSON number. After that, `Ok(None)` means a clean end. A partial
message produces a truncation error. For example, seven buffered bytes of five-byte
commands yield one command, then an error for the remaining two bytes.

Offer module-specific encoding and decoding alongside existing entry points.
Preserve each type’s declared layout and context such as the
[DNS record type and length](../../protocols/application/dns/src/record/record.rs).
The codec alone cannot infer those values from a payload.

## Macro cooperation evidence

On 2026-12-31, an isolated `cargo check --offline` with Rust 1.100.0 against
`60ede716` used `bnb` without default features and XML with defaults. Each attribute
compiled alone. Both orders together produced E0592 for `to_bytes`, `decode_prefix`
and `decode_exact`, even with both builders disabled.

```rust,ignore
#[bnb::bin(big, no_builder)]
#[xml::xml(no_builder)]
pub struct Event {
    pub id: u32,
}
```

The [binary decoder](../../codecs/bitsandbytes/bnb-macros/src/bitstream/generate/entry_points.rs)
and [XML macro](../../codecs/xml/macros/src/lib.rs) both emit inherent methods.
Any shared-type design needs a way to suppress or separate these methods while
preserving standalone callers. The probe covered only a plain named struct.

### What a schema derive can see

**Observed.** A scratch derive printed its input on Rust 1.100.0 with
`cargo check --offline`. Each codec was tested separately with builders off.

| Derive position | XML with an attribute | Binary with a temporary count |
| --- | --- | --- |
| Before the codec attribute | Sees `#[xml(attribute)] id: u32` | Sees `count: u16`, its read/write directives and `items: Vec<u8>` |
| After the codec attribute | Sees only `id: u32` | Sees only `items: Vec<u8>` |

The [XML field parser](../../codecs/xml/macros/src/fields.rs) consumes its
options. The [binary expander](../../codecs/bitsandbytes/bnb-macros/src/bitstream/bin/structs/named.rs)
also removes temporary fields. Here the count is part of the wire layout.
It must not acquire a logical field ID just because an early derive saw it.

**Mechanism probe.** After each real codec macro, a scratch attribute emitted
a diagnostic derive and a helper attribute containing a manually supplied
mapping. The derive saw the final Rust fields and the mapping in both cases.
This tested token transfer only. It did not extract mappings automatically,
generate a schema, or combine both codecs on a single type.

**Recommendation.** Let each codec resolve its own representation and pass
the result to schema generation when requested. Use the final Rust fields
for the logical schema. Keep helper attributes private to the macros and
keep plain codecs usable without schema. Share ordinary host-side code for
field IDs, generics and diagnostics where the rules match. Separate macro
invocations still parse their inputs separately even if they share a library.
Keep contract publication and alias identity outside the format parsers.

**Decision.** To inspect an existing XML type, add only `#[derive(Schema)]`
below `#[xml]`. Keep `#[xml(attribute)]` on the field. The schema must report
both `id: u32` and its attribute mapping without a second opt-in.

**Import probe.** A scratch attribute immediately before the real XML macro
saw `Schema`, `renamed::Schema` and `Describe` exactly as written. All three
invoked the same diagnostic derive after XML expansion. Matching the final
path segment alone misses `use …::Schema as Describe` and cannot establish
the identity of an unrelated derive named `Schema`. This tested token
visibility, not automatic mapping generation.

**Open.** Explore `#[xml(schema)]` with `#[derive(Describe)]` as an explicit
fallback for a renamed derive. Test contract expansion separately. Diagnose
any missing mapping promised by a contract.

## Runtime traits

**Decision.** Generate independent, format-specific implementations. For
`Event<T>` with a directly encoded `payload: T`, the JSON writer requires
`T: json::Encode` and the JSON reader requires `T: json::Decode<'de>`.
The input lifetime allows the reader to borrow. Each direction works without
the other, schema inspection or support for another format.

Keep module functions as the usual entry points. Keep field presence distinct
from writing a standalone value. An optional field can disappear from an
object, but a standalone JSON value cannot disappear.

| Boundary | What belongs there |
| --- | --- |
| Nested value | Operate on the format's current reader or writer. Preserve the enclosing scope. |
| Complete message | Module functions own exact consumption, framing checks and output rollback as applicable. |
| Generic caller with a bounded frame | Pass a decoder function or closure. Capture context when needed. |

[bnb](../../codecs/bitsandbytes/bnb/src/bitstream/codec.rs) already uses
bit sources, sinks and layouts. [XML](../../codecs/xml/src/decode.rs) gives
the nested decoder a bounded element and lets the caller check the boundary.
Keep these traits independent. An exact decoder cannot replace either nested
operation. Reuse domain conversions such as `UserId::try_from` across formats.

**Scratch evidence.** Three offline Rust tests compared passing
`Command::decode_exact` or `Row::decode_exact` to a generic function with
implementing a shared `Exact<'de, T>` trait on format markers. Both paths
preserved a borrowed XML attribute pointing into the input and the native
errors for trailing binary data and a second XML root. The five-byte binary
command and XML row each re-encoded to the original input. The adapter trait
needed two implementations in this probe. The function approach needed none.

Two further tests modeled JSON missing, null and numeric values. A generic
field with an option alias supported an encode-only inner type and a
decode-only inner type separately, respecting `required`. These tests did
not exercise a JSON parser, generated traits or performance.

**Alternatives.** A format parameter such as `Encode<Json>` can help a
generic caller select a format by type. It still needs a mapping per format.
A shared visitor can reuse one custom field walk if several formats agree
on structure and field semantics. Revisit either when a caller or custom
implementation needs that capability.

### Handwritten JSON methods

**Decision.** Handwritten JSON methods take a non-copyable handle by value.
Each handle borrows the cursor for one JSON value. The signatures inside `json`
are `fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError>` and
`fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError>`. The
first decoder lifetime belongs to the input bytes. The second covers the
short borrow of the cursor. Internal dispatch remains open.

A scalar operation consumes the handle. An object operation consumes it
and lends the closure an object scope that can process many fields. The
parent decides omission before handing out a child handle. Keep constructors
and raw cursors private so nested code cannot advance into a sibling.
Consuming the handle prevents reuse, but Rust permits dropping it unused.
Reject success unless the method completed exactly one value. Propagate
a returned error before checking completion. An outer entry point still owns
trailing-input checks and the destination's rollback policy.

**Scratch evidence.** Ten standalone Rust tests exercised token fixtures
and a fallible sink. Both a mutable reader and a consuming handle retained
a borrowed string across the next read. Two unchecked cursor writes of 7
and 8 formed 78. A separate compile check rejected reuse of a consumed
scalar handle with E0382. Dropping an unused handle still allowed empty
success. A completion check caught it and preserved a propagated sink error.
The nested writer produced `{"actor":{"id":7}}` and left a prefix when the
sink rejected 7. These probes did not test a JSON parser, escaped strings,
or enforcement of complete nested scopes. When a custom method ignored the
sink error and returned success, the completion flag detected a missing
value but lost the original cause. Preserving that cause remains open.

### Resource limits

**Observed.** [XML limits](../../codecs/xml/src/reader.rs) default to 8 MiB
per document, depth 64, 128 attributes per tag, 100,000 elements and 1 MiB
per text or CDATA event before normalization. [BitBuf](../../codecs/bitsandbytes/bnb/src/bitstream/bitbuf.rs)
distinguishes reserved capacity from a hard bound on live input. These
controls measure different resources.

Three offline scratch tests exercised the existing codecs. XML accepted
an exact fit and rejected one less byte, level, element or attribute for
both ignored and preserved extensions. Zero depth was an invalid configuration.
A bounded five-byte buffer rejected an oversized push without losing a partial
command, then decoded two successive five-byte commands. A five-byte reservation
alone accepted ten bytes.

**Recommendation for new JSON readers.** Give `json::decode::<Event>(input)`
finite defaults. Offer a reusable decoder with selective overrides, following
XML's builder pattern. Keep the units explicit and the limits format-specific.
Choose numbers after measuring representative inputs.

| Resource | Scope |
| --- | --- |
| Input bytes and total values | Per complete message. Retrying incomplete input must not charge the same value twice. |
| Nesting depth | Simultaneously open objects and arrays. A root container counts as one. |
| Array elements and object members | Per container, including skipped content. |
| String and key length | Decoded UTF-8 bytes per string or key. The input limit also bounds the escaped spelling. |
| Duplicate tracking | Per-object bound plus a cap across all open objects. Release storage when an object closes. |
| Buffered input | Live unread bytes, independent of the number of messages already processed. |

Check before growing codec-owned storage. Apply the same checks during
ordinary reads, skips and capture. Report the exhausted resource, bound and
location. Keep a policy violation distinct from incomplete input, insufficient
caller scratch and a full transport buffer. Input size alone cannot bound
heap use by decoded values, allocator overhead or custom conversions.

**Decision.** Only explicitly published resource limits enter compatibility
history. Decoder defaults and local endpoint overrides remain operational
settings. If v2 lowers its default from 1 MiB to 64 KiB and rejects a 96 KiB
v1 message, CI reports `byte limit uncovered` without blocking on size when
no byte limit was declared. If a supported contract promised acceptance
through 1 MiB, CI blocks a published reader that rejects the same message
on size. Other compatibility checks still apply in both directions.

### JSON objects and arrays

**Recommendation.** Consume the value handle with `object` or `array`.
Let the closure borrow the container until it returns. For
`{"name":"Ada","items":[7,9]}`, a writer can call `o.field("name", &name)?`
and `o.field("items", &items)?`. For computed elements, offer a closure
that writes one `a.element(&value)?` at a time. The scope owns punctuation.

**Decision.** For handwritten object reads, use `o.each(|key, value| …)?`.
The object scope drives iteration. Each callback must consume its value or
explicitly skip it before returning success. Skipping must validate syntax,
check for duplicate keys and respect limits.

For arrays, keep `while let Some(n) = a.next_element::<u32>()?`. A callback
handling the `items` field can sum its elements without building a vector.
An array read that succeeds must consume the entire array.

**Scratch evidence.** Five standalone tests used predecoded tokens and
an output operation log. Both loop and callback read reordered fields,
borrowed the name, skipped an extra field, summed the numbers and reported
missing and duplicate known fields under explicit caller checks. Rust
rejected advancing while the previous value was still used (E0499).
Runtime checks rejected dropping an unread value and leaving an array early.
Retaining a small copyable error in the scope preserved an ignored child
failure and its index. The output log checked nested operation order only.
Escaped keys, actual JSON syntax, streaming and retention of non-copyable
causes were outside the probe.

### Duplicate JSON keys and unknown fields

**Decision.** Reject repeated decoded names within each object,
including unknown names and objects inside skipped values. Compare names
after escape decoding. For example, `"id"` and `"\u0069d"` collide, while
`{"id":7,"extra":{"id":9}}` has two separate scopes. Report the second
key's location before delivering its value to a handwritten callback.
Even when skipping `extra`, reject `{"extra":{"x":1,"x":2}}` at the second `x`.

This makes duplicate detection independent of which fields a release knows.
Bound key tracking per object. On exhaustion, report a limit error and
stop decoding. The storage strategy and limit values remain open. No
performance comparison has been made.

**Decision.** By default, generated JSON readers validate unknown fields and
discard them. Skipping still enforces syntax, duplicate checks and resource
limits throughout the value. Forwarding contracts must preserve unknown
fields through re-encoding. Record the resolved policy in each published
mapping so CI can reject a forwarding guarantee that the reader cannot meet.
Unknown enum tags retain their separate policy.

If v2 reads a missing `source` and writes `{"id":7,"source":"gps"}`, check
the following against each supported v1 reader, assuming the other fields agree.

| V1 handling of an unknown key | Consequence for the v2 writer |
| --- | --- |
| Reject | Fail even if v2 writes the new key only sometimes. |
| Skip | Reading succeeds. Forwarding fails if v1 must retain the full value. |
| Preserve | Verify that re-encoding retains the new key and value when forwarding is promised. |

**Observed.** Seven additional inputs per library used the same typed Event,
versions and entry points as the comparison below. Isolated offline runs
confirmed the combined run. All five read an escaped spelling of `id` and
treated an escaped duplicate like a literal duplicate. All accepted repeated
unknown keys both at the root and inside an unknown object, and accepted
an inner `id` distinct from the outer one. For an extra `"x":[1,,2]`,
Musli and Nanoserde returned ID 7. Serde JSON, Facet JSON and Miniserde
rejected that input. These are observations about these specific calls.

### Forwarding JSON through a typed reader

**Observed.** [XML capture](../../codecs/xml/src/capture.rs) keeps an immutable
typed value and document metadata together. An offline scratch test preserved
an unknown attribute and child through re-encoding. Encoding the result of
`into_inner()` lost both, as expected.

Four more tests used serde_json 1.0.158 as a comparison fixture. For
`{"id":7,"name":null,"source":{"kind":"gps"}}`, the reader knew `id` and
`name: Option<String>`. Its ordinary writer omitted `None`.

| Operation | Result in the fixture |
| --- | --- |
| Keep the original JSON alongside the typed view | The raw value retained both explicit null and the unknown object. The typed value alone re-encoded as `{"id":7}`. |
| Store unknown members in a flattened map and change ID to 8 | The unknown object survived. The known `name` key disappeared. |
| Change only ID in a JSON value tree | Both untouched fields survived. This example did not test arbitrary numeric precision. |
| Reverse two records with different sources | Per-record extras followed their owners. A separate lookup by original index returned the wrong source. |

**Decision.** V1 supports read-only forwarding. `json::capture::<Event>(input)?`
returns a wrapper with a typed view of the validated input. Enforce duplicate
checks and resource limits during capture. Callers can inspect `event.id`
and forward the wrapper with `json::encode_into(&event, &mut out)?`. In the
example above, forwarding retains both `"name":null` and the unknown `source`
object. Only explicit exact replay promises byte identity.

Calling `into_inner()` gives up the preservation guarantee. Callers can edit
the extracted value and encode it normally. Editing a capture while retaining
untouched members is deferred. A forwarding contract must expose the capture
path even when another alias of the same type discards extras. A borrowed
capture can keep the whole input buffer live.

## Where the field walk happens

**Exploration.** For a separate two-field example, take `Event { id: u64, timestamp: u64 }`.
An author could write `#[codec(json, toml, msgpack)]` with any of these designs.

| Design | What visits the fields | What changes when another format joins |
| --- | --- | --- |
| A. Shared traversal | Generated code calls a generic map writer or reader. | A new backend reuses compatible walks. Different field identities or omission rules can require another mode. |
| B. Independent derives | Each format analyzes the Rust item and emits its own calls. | Each derive owns its rules and diagnostics, including any repeated work. |
| C. Descriptors | A format reads field metadata and accesses the value through it. | A new consumer can inspect the same description. Even plain codecs need internal metadata. |
| D. Shared analysis, specialized output | Analyze the item once, then generate calls from each format's resolved mapping. | Add a mapping and emitter. B and D can produce identical Rust. |

**Working recommendation.** Start the comparison with D. Reuse field identity,
generic parameters and diagnostics. Let a format resolve names, presence and
defaults once for both executable code and optional schema output. Keep token
scanning, escaping and end-of-input checks in each format's reusable runtime.
This fits the existing split between bnb's generated layouts and entry helpers,
and XML's generated element implementations and document parser. Neither needs
to implement a generic map. Scalar conversions alone do not justify a common
runtime trait. Revisit A for custom structures that need to visit several fields.

**Observed in scratch projects.** Each derived type round-tripped
`{"id":7,"timestamp":42}`. For duplicate keys the input had `"id":7,"id":9`.
For trailing input a space and `{}` followed the complete object. Cells report
the returned ID or rejection at the named entry point.

| Library and JSON entry point | Generated Rust and runtime behavior | Duplicate | Trailing | Packages |
| --- | --- | --- | --- | ---: |
| Serde 1.0.230, serde_json 1.0.158 · `serde_json::from_str` | Generic struct calls and a map visitor. The visitor checks duplicates and the JSON entry point checks the end. | Error | Error | 11 |
| Facet 0.46.5, facet-json 0.46.1 · `facet_json::from_str` | Derive supplies a static shape. The writer traverses the value through a reflected view. | 9 | 7 | 27 |
| Musli 0.2.1 · `musli::json::from_str` | Generic implementations per mode. The first key is index 0 in Binary and “id” in Text. | 9 | Error | 9 |
| Nanoserde 0.2.1 · `Event::deserialize_json` | Direct JSON field calls and key matching over a shared tokenizer. | 9 | 7 | 2 |
| Miniserde 0.1.47 · `miniserde::json::from_str` | A boxed map state machine yields dynamically dispatched values without a full type descriptor. | 9 | Error | 8 |

All five returned ID 7 for reordered keys and an extra integer field, rejected a
missing timestamp and accepted `u64::MAX` as ID. These observations apply to
these calls and inputs only. Exact consumption and duplicate handling need
separate tests regardless of the traversal design.

Inspected nightly derive expansions and library source. Ran separate Cargo
projects on Rust 1.100.0 with defaults plus Serde derive and Musli JSON.
Nanoserde used only json and std. Packages count distinct name/version pairs in
`cargo tree --edges normal,build` excluding the probe. Counts measure dependency
scope alone. No build speed, throughput, allocation or size ranking follows.

## Crate boundaries

**Decision.** Start with three directly usable public crates. A JSON-only
app adds `codec` with the `json` feature. A domain crate can use `schema`
alone. A JSON publisher adds `codec` and `contract`. The latter brings in
`schema` transitively. Defer a facade until consumers need one. Package names
remain illustrative.

| Consumer | Needs | Should be able to omit |
| --- | --- | --- |
| `json::decode::<Event>(input)` | Selected codec runtime and its generated mapping | Schema inspection and contract history |
| `Event::schema()` | Logical descriptors and any declared mappings | Format parsers for a type with no codecs, publication tools |
| `BatchEventContract` | Schema for the concrete type and publication metadata | Undeclared codecs, filesystem access and CI tooling |
| `contract check` | Exported descriptors, supported snapshots and compatibility rules | Linking the checker into application binaries |

**Implementation implication.** Contract-generated code must work when
`schema` is absent from the publisher's direct dependencies. One option is
to resolve schema helpers through a re-export in `contract`. Test that case
with a renamed `contract` dependency too.

**Working recommendation.** Neither codec nor schema needs to depend
unconditionally on the other. When both are requested,
generate the mapping at the type definition. Keep history and comparison on
the host. Start with shared macro analysis for new declarations, re-export
macros through their owning packages and measure host build costs separately.
Leave bnb and XML independent.

**Alternatives.** A single feature-gated package simplifies imports and
generated paths but shares release cadence and enabled features across users
of that package in a build. A thin facade over independent packages offers
both entry points at the cost of testing more import paths. A facade does
not itself solve macro cooperation or alias publication.

**Repository checks.** On `60ede716`, offline Cargo trees without defaults
showed bnb still depends on its macro crate. XML had no direct normal or build
dependencies and enabled its macros and base64 with defaults. The existing
`rsl::codec` path already names bnb. In a scratch consumer with Rust 1.100.0,
`#[rsl::codec::bin(big)]` on a one-field struct failed with E0433 using only
`rsl` with feature `codec`. Its macro fell back to `::bnb`. Adding a direct
`bnb` dependency with defaults disabled passed `cargo check --offline`.
Test direct, renamed and facade-only imports before promising one dependency.

**Open.** A contract attribute on a type definition can request schema
generation there. An attribute on an alias sees the target path but cannot
inspect another crate's fields. For an external `Event<Batch>`, require the
defining crate to expose schema metadata or provide a separate descriptor.
The alias owns its publication history. Decide how to diagnose missing
metadata without forcing schema generation on every plain codec.

### Procedural macro packages

**Observed in scratch workspaces.** A domain crate used schema alone. A
publisher used codec and contract, with contract re-exporting schema.
Each runtime re-exported its own pass-through attribute from a host macro
package. All three layouts used Cargo resolver 2. A domain-only check enabled
only the schema macro feature in each layout. A workspace check combined
features within each shared macro package.

After warming the workspace, edit only the indicated macro body and repeat
`cargo check --offline --workspace --message-format=json`. Cargo reported
these application crates as non-fresh, excluding runtimes and host packages.

| New proc-macro packages | Codec edit | Contract edit |
| --- | --- | --- |
| One feature-gated package | Domain and publisher | Domain and publisher |
| Codec separate, schema and contract together | Publisher | Domain and publisher |
| One per public crate | Publisher | Publisher |

**Decision.** Use separate `codec-macros`, `schema-macros` and `contract-macros`
packages. Each public crate re-exports its own macros. This keeps codec and
contract edits isolated from schema-only consumers in the tested layout.
All three share one small host-side helper library. Consumers need no direct
dependency on the helper or macro packages.

**Proposed split.** Changes to the helper can affect every macro. Share
parsing of field IDs, generic parameters and
diagnostics where identical. Keep format mapping in codec, logical descriptors
and bound-based conversions in schema, and publication identity in contract.
Contract can request schema expansion without owning a second schema emitter.
Leave the existing bnb and XML macro packages independent.

The extra packages cost release coordination. Revisit the split if shared
edits dominate. The probes measured rebuild scope with
stub macros, not build speed or production code generation. No layout makes
separate macro invocations share a parsed item automatically.

### What the host helper should share

**Decision.** Start with small functions over borrowed `syn` nodes, such as
`field_id(&field.attrs)`. Use the Rust syntax tree as the common representation.
Extract a shared type only when the same logic recurs across macros. For
example, if multiple macros repeatedly pair a parsed ID with its source span
for diagnostics, extract that pair. Defer a general field view or item model.

Keep the original type syntax and where clause. Each emitter adds its own
trait bounds. Read an alias's target path and arguments directly from the
alias declaration.

For `#[field(id = 2)] #[json(required)] actor: Option<UserId>`:

| Owner | Responsibility |
| --- | --- |
| Host helper | Provide reusable ID parsing and diagnostics. Preserve the field name, type tokens and spans. |
| JSON macro | Resolve required key and inferred null for `None`. Use that mapping for code generation and pass it to schema when requested. |
| Schema macro | Describe the optional logical value and retain `UserId` identity. Associate field 2 with the JSON mapping. |
| Contract tooling | Compare the published descriptor against supported releases. A new required key can reject an old writer's omission. |

Keep XML occurrence rules and binary temporary fields in their existing
macros. A shared `optional` flag cannot distinguish a nullable JSON value
from a key that may be absent. The helper does not mediate between running
macros or hold the runtime schema graph.

**Observed.** In the warmed three-macro fixture, a no-change workspace check
reported all artifacts fresh. Editing only the helper function body caused
Cargo to recheck all nine packages, including both consumers. Keep
format-specific changes local even when they reuse common parsing functions.

In a separate offline XML check, `#[xml(attribute)] id: Option<u32>` compiled.
Replacing the field type with `Maybe<u32>` for `type Maybe<T> = Option<T>`
failed with E0277 for `Option<u32>: XmlEncodeValue`. The XML occurrence parser
matches the final path segment. The two spellings denote the same Rust type,
but a macro inspecting those tokens alone cannot establish that equivalence.
This probe covered the existing XML macro only.

### Aliases and generic fields

**Scratch evidence.** Seven standalone Rust tests modeled a JSON field as
missing, null or a number. They used hand-written implementations and a
mapping descriptor, without a JSON parser, schema derive or production codec.
For `Event<T>`, Rust selected the same implementation for `Option<u32>`,
`type Maybe<T> = Option<T>` used as `Maybe<u32>`, and a renamed import.
All three agreed on presence metadata, reading and writing with and without
`required`. An unrelated type named `Option` retained its own behavior.
A separate compile probe rejected a blanket implementation for every `T`
alongside a specific one for `Option<T>` with E0119.

**Recommendation.** Let the macro carry explicit field policy and generate
calls against the field's Rust type. Let Rust select the implementation.
Put default behavior on the format trait, implement it for supported types
and let the option implementation override it. Share the resolved presence
rules with schema output. This does not require a universal codec trait.
An alias can still have its own published contract identity.

**Nested option probe.** With `Option<Option<u32>>`, treating every encoded
null as an absent field collapsed `None` and `Some(None)` in the probe.
Deciding omission before encoding the inner value let the probe round-trip
all three states for an omittable key. See the JSON field presence decision above.

## Open design work

1. **Macro cooperation.** The pilots use separate wire types. Shared types still
   need a way to resolve inherent method and builder conflicts, and an explicit
   mapping path for custom codecs and unusual derive imports.
2. **Evolution.** Exercise concurrent ID allocation across independent branches
   and decide when additional wire formats warrant their own compatibility rules.
3. **Research and measurement.** Compare custom structures under shared and
   specialized traversal. Study Schemars, Specta and
   [ProtoJSON integer mapping](https://protobuf.dev/programming-guides/json/)
   before adding cross-language tooling. Measure build time, binary size,
   allocations, borrowing, streaming and malformed input before making
   performance claims.
