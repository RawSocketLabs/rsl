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

A JSON mapping lists all emitted keys in order. Readers reject null, require
keys with a null default, substitute integer defaults for absent keys and
validate then skip unknown fields. A null mapping means logical coverage only.
Widths and units belong to logical fields. Renaming a Rust member while
keeping its number and wire key leaves the snapshot unchanged.

The checker verifies declared semantics. It cannot infer a change of business
meaning under an identical ID and mapping. Review such edits explicitly.
Local byte limits are uncovered. Recursive graphs, custom conversion evidence
and published resource guarantees require later snapshot formats.
