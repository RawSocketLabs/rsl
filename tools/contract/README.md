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
Local byte limits are uncovered. Custom conversion evidence and published
resource guarantees require later snapshot formats.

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
#[contract(version = 1)]
#[codec(via = u64)]
#[derive(Clone, Copy, contract::schema::TryFrom)]
#[schema(min = 1)]
pub struct UserId(u64);

impl From<UserId> for u64 {
    fn from(id: UserId) -> Self { id.0 }
}
```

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
Enum publication remains outside the current snapshot grammar.
