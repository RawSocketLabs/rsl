# Contract history

Run from the workspace root. The host binary reads the compiled fixture catalog.
Only unsigned scalar fields are publishable in snapshot format 1. A contract name
identifies its single root definition. Field numbers are scoped to that root.

```sh
cargo run -p contract-cli -- check --base origin/main
cargo run -p contract-cli -- snapshot Event
cargo run -p contract-cli -- check --base origin/main --publish --json
```

Start with a current trunk ref. The first command allows unpublished drafts.
The second creates the current version exclusively, so use it only for a new
version. Add the new number to the contract's supported list in the same change.
The final check requires matching snapshots and support entries. It never edits
history. Status 0 means compatible, 1 means incompatible and 2 indicates invalid
evidence or a tool error. JSON output carries status, notices and errors.

The first merge to trunk freezes the exact snapshot bytes. Preserve all old
versions, including retired ones. Retire versions by removing their numbers
in a separate policy change. An explicit empty list retires every version.
The checker compares both directions against the accepted support list and
continues checking retired field IDs across the entire history.

A JSON mapping lists keys in writer order. Format 1 readers reject null, require
keys with a null default, substitute integer defaults for absent keys and
validate then skip unknown fields. A null mapping means logical coverage only.
Widths and units belong to logical fields. Renaming a Rust member while
keeping its number and wire key leaves the snapshot unchanged.

The checker verifies declared semantics. It cannot infer a change of business
meaning under an identical ID and mapping. Review such edits explicitly.
Local byte limits are uncovered unless the contract publishes a capacity.
The checker reports how many conversion examples it checked and leaves other behavior unverified.

## JSON presence

Format 2 records text and option nodes and stores extra field policies under
`presence`. Existing mappings without this extension retain their original
bytes. A plain `Option<T>` accepts missing or null and omits `None`. Use
`#[json(required)]` to require a nullable key or `#[json(none = null)]` to
write it even when missing on input. Only `#[json(three_state)]` permits
`Option<Option<T>>` on a field. The outer option controls omission.

An unsigned default applies to missing keys. On a scalar, `null_as_default`
also accepts null. On an option, null always means `None`. Only
`omit_if_default` suppresses the default value. The checker compares possible
omissions against required keys in both directions and checks that shared
missing and null inputs keep their meanings. See the Update fixture.

## Arrays and byte strings

Plain `Vec<u8>` and `[u8; N]` use JSON number arrays. Apply `#[codec(bytes)]`
to either field to read mixed-case hexadecimal and write lowercase hex.
Add `#[json(base64)]` to that field for standard padded Base64. Whitespace
inside either encoding is invalid.

Fixed arrays require exactly N elements or decoded bytes. On unsigned arrays,
`#[codec(pad = 0)]` fills a missing tail with zeros. Combine the settings as
`#[codec(bytes, pad = 0)]` for short binary inputs. Writers always emit the
complete array. No reader truncates excess elements.

Format 2 stores length on the sequence node and binary encoding and padding on
each mapped member. The checker compares encoding per field, even when two
fields share one array type. A shorter writer can feed a longer padded reader.
The reverse direction fails because the shorter reader rejects excess input.
The Payload fixture exercises numeric, hex and Base64 fields together.

## Unsigned domain values

A copyable tuple struct can publish its own identity and JSON integer mapping.

```rust
use codec::{Cases, Input::Number, codec};
use contract::contract;

#[contract(version = 2)]
#[codec(via = u64, cases = USER_ID_CASES)]
#[derive(Clone, Copy, contract::schema::TryFrom)]
#[schema(min = 1)]
pub struct UserId(u64);

const USER_ID_CASES: Cases<UserId> = Cases::new()
    .reject(Number("0"))
    .accept(Number("1"), UserId(1))
    .accept_canonical(Number("7"), UserId(7), "7")
    .accept(Number("18446744073709551615"), UserId(u64::MAX));

impl From<UserId> for u64 {
    fn from(id: UserId) -> Self { id.0 }
}
```

For `#[codec(via = u64)]`, each input is the text of one JSON integer.
`Number("7")` feeds the number 7 to the reader. A rejection must
come from `TryFrom`. Malformed JSON, trailing values and overflow make the
example invalid. Expected inner values and canonical outputs must respect
the declared minimum. The same rules apply to other unsigned widths.

Add `from_str` to accept JSON strings alongside numbers. Implement
`FromStr` on the domain type and enforce its invariants there. For example,
a reader that requires an `id:` prefix on text can declare these cases.

```rust
use codec::{Cases, Input::{Number, String}, codec};

#[codec(via = u64, from_str, cases = IDS)]
#[derive(Clone, Copy, contract::schema::TryFrom)]
#[schema(min = 1)]
pub struct UserId(u64);

impl core::str::FromStr for UserId {
    type Err = core::num::ParseIntError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.strip_prefix("id:").unwrap_or_default()
            .parse::<core::num::NonZeroU64>()
            .map(|id| Self(id.get()))
    }
}

impl From<UserId> for u64 {
    fn from(id: UserId) -> Self { id.0 }
}

const IDS: Cases<UserId> = Cases::new()
    .accept_canonical(Number("7"), UserId(7), "7")
    .reject(String("7"))
    .accept_canonical(String("id:7"), UserId(7), "7");
```

Numbers still use `TryFrom`. Strings use `FromStr` directly after JSON
unescaping. The writer always uses the unsigned conversion. Schema inspection
reports `JsonUnsignedFromStr`. Removing string support breaks compatibility
while a supported release promises it, even without any declared cases.
Snapshots add `from_str: true` on mixed scalar nodes and `string: true` on
their string cases. Legacy scalar examples remain numeric.

Acceptance freezes the expected newtype's inner integer. Replay compares
it directly with the decoded inner value, so changing the reader cannot
reinterpret both sides of the comparison. Canonical checks independently
run the writer and compare its exact bytes. Both checks travel with nested
uses and remain obligations while their release is supported.

The codec calls the same constructor as direct callers. Omit the `TryFrom`
derive for handwritten validation and test its boundaries against the declared
minimum. Conversion errors retain the token offset and the original owned
`Error + Send + Sync + 'static` error through `err.cause::<E>()`. Parse failures have
no domain cause. The checker compares each writer's minimum against each
supported reader's minimum. A lower writer minimum can introduce values the
reader rejects. This check cannot prove handwritten conversion behavior.

Format 2 uses a named `newtype` node with an unsigned width and optional
inclusive minimum. An empty JSON member list on this node denotes integer
coverage. A null mapping keeps only the logical guarantee.

## Shared declarations

Format 2 stores a root-first list of concrete nodes. Each record has an owner
key, ordered argument references and fields sorted by ID. A sequence references
its element through its sole argument. References are local to one snapshot.
The checker follows pairs of writer and reader nodes, including recursive edges.
It rejects graphs above 1,024 nodes or comparisons above 100,000 node and field
visits per direction. Existing flat publications retain format 1 bytes.

Use `#[contract(version = 2)] pub type BatchEvent = Envelope<Batch>;` to publish a
concrete use. Different aliases keep separate histories. Put field IDs on the
underlying declaration once. Use `#[schema(owner = "OriginalName")]` after the
schema derive to preserve an owner across renames or disambiguate declarations.
When removing a member from a shared declaration, append a line such as
`Source 3` to `contracts/retired.txt` in the same review. Never remove previous
lines. Dropping an entire parent reference does not retire a child's IDs.

## Assign IDs

From the root with an up-to-date base, select one top-level owner explicitly.

```sh
cargo run -p contract-cli --no-default-features -- assign codecs/contract/fixture/src/lib.rs Source --base origin/main
```

This builds without the publisher so incomplete declarations can be repaired.
The command reads the same source path at the base and all historical IDs.
It adds missing field or variant annotations above the highest known ID.
A disappearance alongside an unnumbered member requires manual resolution.
Keep the old ID for a rename or set a fresh ID for a replacement. For unpublished
enums the base source and explicit ledger are the available evidence. Moving
a declaration between files requires extra review. Conditional members, files
with a BOM or shebang, and ambiguous selections require manual assignment.
Assignment skips unknown fallbacks and preserves explicit tag overrides.


## External tags and string inputs

With `#[contract(version = 1, closed)]` and `#[codec(json, external)]`, each
single-payload variant has a stable ID and a JSON key. For example,
`#[variant(id = 3, tag = "frequency")] Static(u32)` writes `{"frequency":7}`
for `Static(7)`. Exactly one recognized key must appear, even when another
recognized key has a null value. Unrelated members are validated and skipped.

`#[codec(json, external, from_str)]` also accepts strings through the enum's
`FromStr` implementation. Writers still emit objects. Inspect
`Representation::JsonExternal { tags, from_str }` and follow each tag's
`field` to its variant ID and payload. Format 2 stores the input flag under
`external.from_str`. An enum without `external` retains its adjacent layout
when JSON is covered.

Changing layouts fails compatibility in both directions. Adding string input
is compatible. Removing it fails while any supported release promises it.

## Handwritten parser cases

Attach a constant list or typed slice to the codec. A child needs only
`Schema` to contribute its cases. Each JSON publication freezes one copy
per concrete child in its own history, even if several fields use that type.
Logical-only publications skip the JSON checks. List only independently
versioned contracts in the publisher catalog.

```rust
use codec::{Cases, Input::String, codec};
use contract::{contract, schema::Schema};

#[codec(json, external, from_str, cases = TARGET_CASES)]
#[derive(PartialEq, Schema)]
#[schema(closed)]
pub enum Target {
    #[variant(id = 3, tag = "frequency")]
    Static(u32),
    #[variant(id = 1, tag = "preset")]
    Preset(u8),
}

// The handwritten FromStr implementation is unchanged.
const TARGET_CASES: Cases<Target> = Cases::new()
    .accept(String("7"), Target::Static(7))
    .accept_canonical(String("007"), Target::Static(7), r#"{"frequency":7}"#)
    .accept(String("4294967295"), Target::Static(u32::MAX))
    .reject(String("4294967296"))
    .reject(String("bad"));

#[contract(version = 1)]
#[codec(json)]
pub struct Request {
    #[field(id = 1)]
    pub target: Target,
}
```

Here only `Request` needs a catalog entry. To give `Target` independent
history too, replace its schema derive and closed annotation with
`#[contract(version = 1, closed)]` above the codec and keep `PartialEq`.

`Number("7")` supplies JSON `7`. `String("7")` supplies JSON `"7"`. The
unsigned reader accepts string cases only with `from_str`. External enum
cases exercise the string reader. A mismatched kind fails snapshot creation, even for a rejection.
The reader already identifies the kind in published history, so existing
snapshots keep their original bytes. These cases describe specific promises.
Keep parent-specific checks in private tests if other parents should be free
to change that behavior.

Existing `contract::Examples` and `#[contract(examples = CASES, ...)]` remain
supported. Register each list in one place only.

The builder is the finished list. It stores 16 checks inline by default.
Use `Cases<Target, 32>` for a larger capacity. Exceeding capacity in a
constant fails compilation. The paired call uses two slots and produces
the same snapshot as separate `accept` and `canonical` calls in that order.
Use `&[Case<Target>]` for a typed slice. Existing `&[Example<Target>]` slices still work.

For external enums, inputs are string contents. The snapshot stores the independently supplied
value as an encoded JSON object or null for rejection. The checker quotes
each input and calls the actual JSON decoder. Accepted inputs must equal
the decoded expected object. Rejections require a conversion error, so a
decoder limit cannot satisfy a negative case.

`canonical` freezes the supplied output literally. The checker decodes the
input and compares the JSON writer's bytes with the UTF-8 bytes of the
expected output. Even a change from `{"frequency":7}` to `{"frequency": 7}`
fails. This promise applies only to the listed input. It does not select
a different writer or require canonicalization of every JSON value.

One input can have both `accept` and `canonical` promises. A rejection
cannot share its input with another case. Use the constructors in place
of raw tuples when migrating existing declarations.

Snapshot creation checks the current examples before writing. Compatibility
checks replay the draft and every supported release, including examples
removed from the draft. Update examples in a new version. A missing replay
reader fails the check while its examples remain supported. These cases
cover specific inputs only. CI leaves the rest of the grammar unverified.
String examples require a closed, owned, non-generic enum with `PartialEq`
and JSON coverage. Removing the list stops adding cases to new releases.
The compiled conversion and string readers remain available for historical
replay. Keep equality on the enum while supported releases require it.
For a root, `descriptor().examples` now reports replay capability. Use
`(suite.freeze)()?.is_empty()` to tell whether it declares current cases.

## Adjacent tags, forwarding and input limits

Use `#[contract(version = 1, closed)]` for an enum that rejects unknown tags.
Assign `#[variant(id = 1)]` to each known variant. An optional
`tag = "Ready"` keeps its JSON name stable across Rust renames. Named payloads
have their own field IDs, scoped to the enum owner and variant number.
The unit form omits `data`. A single tuple value uses `data` even for null.
Readers accept either member order and validate every skipped extension.

Instead of closing an enum, declare `#[unknown] Unknown(json::Unknown)` to
retain the entire object or `#[unknown(discard)] Other` for explicit loss.
A discarded marker cannot be encoded. A new tag reaching a discarding reader
produces a compatibility notice. A forwarding publication rejects discard.

Use `#[contract(version = 1, forward)]` to publish semantic forwarding or
`forward = "exact"` to guarantee byte identity. The generated marker's
`capture` method validates input and retains the original bytes. Encode the
capture to replay them. Calling `into_inner` drops that guarantee.
For a borrowed schema alias such as `type Label = Text<'static>`, declare
`scratch` and pass a mutable byte slice to `LabelContract::capture`. The
returned view borrows from the input and scratch. Plain Cow strings own
unescaped text only when transformation is needed.

An optional `max_bytes = 98304` sets the marker's input capacity. Lowering
or removing a supported capacity fails compatibility. Other decoder limits
still apply. No throughput or allocation guarantee is implied.

## Streaming

Use `json::decode_prefix` on an already complete prefix. Use `json::Buffered`
for fragmented input and owned results. Drain with `try_next` between feeds.
Call `end_input` and drain again for the final number or a truncation error.
The detailed read distinguishes clean EOF from a minimum additional byte
count. The queue allows one byte of lookahead beyond the message budget.
A buffer error leaves pending bytes intact. Malformed frames are terminal.

`json::encode_slice` stages one message before touching the destination.
With the codec std feature, `json::encode_writer` streams directly and can
leave partial output. Use vector staging when the transport needs atomicity.

## Inspection pilots

The XML macro exports field locations when followed by a derive named
`Schema`. The counted adapter goes above `#[bnb::bin(big)]` and captures
a preceding unsigned temporary and its counted field. The temporary is absent
from the logical field list. Both are inspection pilots. The JSON history
checker rejects publication of unsupported wire mappings.
