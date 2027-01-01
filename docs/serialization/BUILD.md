# Serialization build brief

**Milestone scope.** The [design record](README.md) tracks the eight
implementation phases and their verification. This brief preserves the
original sequence and acceptance criteria. Crate publication, consumer
migrations and release qualification remain separate work.

## First result to demonstrate

Use an in-repo test publisher and disposable Git history for the first
milestone. No downstream integration or production release is required.
The publisher depends directly on `codec` with JSON enabled and `contract`.
The following is the intended source for the first release of a test contract.

```rust,ignore
use codec::codec;
use contract::contract;

#[contract(version = 1)]
#[codec(json)]
pub struct Event {
    #[field(id = 1)]
    pub id: u64,

    #[field(id = 2)]
    #[json(default = 3)]
    pub retries: u32,
}
```

Decode `{"id":7}`, obtain retries equal to 3 and write both keys. Export
the actual compiled descriptor. Publish v1 into a disposable Git fixture.
Change the default to 5 in a v2 draft. The writer still emits both keys.
The first milestone is complete when CI rejects that change with this evidence.

```text
FAIL  Event v1 ↔ draft v2   JSON   field 2 (retries)
      Missing key changes meaning from 3 to 5.
      Witness  {"id":7}
```

Also require a green control. Rename a Rust field while retaining its ID,
logical meaning and explicit JSON key. The compatibility report stays clean.
A wire rename without a compatible mapping fails. Test compilation alone
cannot establish either result.

## Ownership and dependencies

Use the existing workspace's edition, lints, pinned dependencies and path plus
version convention. Initially keep packages unpublished. Proposed locations
below are relative to the workspace root. Confirm package names before release.

| Location | Owns | Dependency boundary |
| --- | --- | --- |
| `codecs/codec/` | `codec`, initially a feature-gated JSON module, no default formats | No required schema, contract or Serde runtime |
| `codecs/schema/` | `schema`, graph builder, borrowed handles, logical and representation descriptors | No parser or contract history |
| `codecs/contract/` | `contract`, publication descriptors and descriptor selection | Depends on schema, usable without codecs |
| Each runtime's `macros/` | Its sibling proc-macro package, re-exported through the runtime | Build host only. Resolve renamed crates. No reverse dependency on the runtime. |
| `codecs/macro-support/` | Shared functions over borrowed `syn` nodes | Start with ID and span helpers used twice. No common format model. |
| `tools/contract/` | Host package `contract-cli` with a pure comparison module and a `contract` binary | Cargo, Git, filesystem, snapshot I/O and reporting stay on the host |

Keep the three runtimes usable with `no_std + alloc`. Gate stream I/O on
`std`. Support runtime-only builds without derives. Avoid implicit linkage to
`rsl::codec`, which already denotes bnb. Leave bnb and XML independently usable.
Use existing Serde fixtures as test oracles only. Bootstrap snapshot JSON with
the first-party codec on explicit host records. Implement the small set of
snapshot primitives in step 2, including arrays, booleans and null. Keep golden
inputs independent of that writer to catch shared bugs. Use a host-only TOML
reader for policy files. Check its MSRV and dependency tree before adding it.

## Build sequence and exit criteria

Each row should leave a working, testable change. Split cross-package work into
reviewable dependent changes. Steps 1–4 together form the first milestone.

| Step | Build | Prove before moving on |
| --- | --- | --- |
| 1. Logical schema | Start with unsigned integers, named structs, ID diagnostics, units and a graph builder. Register a node before visiting its children. Expose schema-only derives. | Inspect a plain type with zero mappings. Reject duplicate IDs at both spans. Test a manually linked cycle. |
| 2. JSON core | Implement the consuming value handles, scoped object callbacks and array pulls, exact slice decoding and transactional vector append. Start with unsigned values, strings and object fields. Validate all skipped content. | Run a handwritten Event round-trip. Reject overflow, trailing input, malformed escapes, duplicate decoded keys inside skipped objects and incomplete scopes. Roll back a late error. |
| 3. Generated mappings | Generate separate JSON read/write implementations, requiredness, defaults and explicit wire names. Pass the resolved mapping to the schema derive. Add the contract attribute, logical-only publication and one typed export fixture. | Compile codec-only, schema-only, contract-only and combined consumers, including a renamed contract dependency. Compare descriptors to real reader/writer behavior. Reject unsupported mappings explicitly. |
| 4. History gate | Export a catalog, freeze the first fixture, add the pure checker and integrate read-only checks into CI. Enforce permanent IDs for simple owners before enabling reviewed retirement. | Demonstrate the red and green controls. Reject retired ID reuse, edits to history, missing exports, stale snapshots and unsupported comparisons. |
| 5. Generic and nested contracts | Add generic definitions, concrete uses, alias descriptors, shared reservations, recursive pair checking and `contract assign`. | Resolve `Vec<Self>` back to its root. A shared change checks both alias histories. An old reader rejecting a wider integer blocks publication. Ambiguous assignments leave that owner untouched. |
| 6. Complete JSON behavior | Add options including three-state fields, conversions and bounds, arrays, bytes, tagged enums, borrowing, scratch, forwarding and custom errors. Extend the checker with each capability. | Run the [representation cases](README.md#representation-decisions) through generated code and snapshots. Compare wire values with independent fixtures. Reject unsupported forwarding promises. |
| 7. Streaming and budgets | Add staged slice writes, direct writer output, prefix decoding and incremental input with explicit EOF. Enforce measured finite limits and explicit contract guarantees. | Try every split of representative frames, final numbers at EOF, truncated suffixes, repeated small feeds, ignored child errors and buffer exhaustion. Verify unchanged slices on every error. |
| 8. Existing codec integration | Pilot XML attribute metadata and a bnb counted payload separately. Add opt-in bridges only after standalone tests pass. | The XML schema distinguishes attributes and children. Temporary binary counts remain layout-only. Existing callers and wire fixtures remain unchanged. |

Land limits for each input operation as it is introduced. Step 7 calibrates
defaults and tests incremental behavior. Do not ship an unbounded interim reader.
Before calling a format supported, gate every advertised mapping on a working
checker or report it as unsupported. Logical-only contracts report zero wire coverage.

### First implementation change

Start with `schema`, `schema-macros` and a separate in-repo fixture crate
that compiles against the public API.
Use `#[derive(Schema)]` on the Event above without the contract or JSON
attributes. Provide `Event::schema()`, `root()`, field lookup, the declared
field ID, logical type and an empty representation list. Keep graph-local
indices separate from the declared field IDs. Document the chosen lifetime
for borrowed handles. Verify that two fields pointing to the same definition
resolve consistently. Add a compile-fail case for duplicate IDs. Extract the
shared helper at its second real caller. Register the packages with the CI
selector in the same change. Leave the codec and publisher out of this diff.

## Publication and review

**Proposed freeze point.** A version becomes immutable when an explicit snapshot
addition lands on trunk. Iterate on a branch without freezing every commit.
For a live declaration, merge the changed behavior and its snapshot together.
A draft can land earlier only as a separate declaration isolated from production
dependents. Crate releases and Git tags have no effect on contract identity.

1. A developer edits ordinary Rust declarations. Keep the current version for
   a semantically identical refactor. Start the next version for a changed
   descriptor. CI compares each draft with every supported release on every PR.
2. Each publishing package supplies a small host exporter listing its descriptor
   roots explicitly. Use Cargo's configured package and feature set to run it.
   Host-only builds of embedded types must declare the intended configuration.
   Refuse to certify target-dependent layouts from a mismatched host build.
   Check the catalog against tracked roots so removal cannot silently skip checks.
3. `contract check` regenerates in memory, compares and reports without writing.
   `contract snapshot Event` writes a new local file for review and proposes its
   support-list addition. Never overwrite published files. Neither command
   stages, commits, pushes, creates tags or publishes dependencies.
4. Git stores `contracts/Event/v1.json` and `contracts/Event/support.toml`.
   New versions join the supported set explicitly. Keep retirement in a
   separate reviewed policy change by default. Check a publication against the
   already accepted policy. An incompatible draft waits for retirement to land.
5. Before merge, recheck against the latest trunk history. Fail on missing
   history, changed published bytes, concurrent version claims or a stale
   support list. A published alias rename preserves its contract name.
   Production packages consume published versions. Keep draft dependents
   confined to development until their snapshot lands.

Use a deterministic, human-readable snapshot with a snapshot-format version,
contract name and version, root reference, named definitions, concrete arguments,
scoped IDs, logical constraints, units and resolved per-format read/write rules.
Keep support policy outside. Sort unordered entries by stable identity. Preserve
wire order where meaningful. Store exact integer bounds without float conversion.
Version the host reader and retain old readers or deterministic in-memory upgrades.
Never regenerate old files simply because the exporter changed.

For the first fixture, run the proposed CLI locally from the workspace root.

```sh
cargo run -p contract-cli -- check --base origin/main
cargo run -p contract-cli -- snapshot Event
cargo run -p contract-cli -- check --base origin/main --publish
```

The first check can report an unpublished candidate. The publication check
requires matching files and support entries. Run it automatically for changes
to live declarations, including transitive schema changes. Resolve the review
base to a trusted commit before comparing. CI needs the base history even if
the candidate deletes the complete contract directory. Fail closed if absent.
Return 0 for compatibility with any notices, 1 for incompatibility and 2 for
invalid evidence or tool errors. Include machine-readable output for CI.

### Acceptance cases for the history gate

| Change to a disposable history | Expected result |
| --- | --- |
| Publish the first snapshot without an older release | Validate IDs and exported mappings. Require the new support entry. |
| Rename only the Rust member while retaining its wire name | Pass without a new version if the resolved descriptor is identical. |
| Remove required JSON key `id` | Fail with the old reader and new writer identified. |
| Accept missing `source` in v2 and always emit it, then require it in v3 | Fail v1 writer to v3 reader while v1 is supported. Recheck after reviewed retirement. |
| Retire v1 then reuse a removed field ID | Fail even when no supported snapshot mentions that ID. |
| Change the snapshot without changing its Rust declaration | Reject stale or rewritten evidence. |
| Add an unrelated field to a recursive child after a cycle edge | Still visit the sibling. Report a mismatch if the old writer cannot meet its new requirement. |
| Reject a 96 KiB input only because of an unpublished local budget | Report uncovered size. Fail if that size was guaranteed in the published configuration. |

## Compatibility engine

- **Pure input.** Compare two resolved descriptors plus explicit policy. No Git,
  clock, registry or network lookup inside the checker. The driver labels each
  result with release pair, direction, representation, path, stable ID and rule.
  Exit successfully on compatible changes with notices, fail on incompatibility,
  and distinguish invalid or incomplete evidence from a clean comparison.
- **Both directions.** For each supported release, compare old writer to new
  reader and new writer to old reader. Match logical fields by scoped IDs, then
  compare actual emitted keys or tags with accepted ones. Compare missing and
  null meanings separately even when current writers emit every field. Report
  undeclared budgets as uncovered. A contract without codecs still checks units
  and logical constraints.
- **Cycles.** Use a work queue of ordered concrete writer/reader node pairs
  plus representation and effective mapping context. Check edge-specific rules
  before deduplication. Record predecessor edges for a finite witness path.
  Revisit a writer node when paired with a different reader node. Bound work
  and reject unresolved references or an exhausted comparison budget.
- **Identity.** Keep graph handles local. Persist an owner key for each published
  definition, shared across generic uses. Default to a stable project-local name,
  with an explicit override for renames or collisions. Reserve IDs against the
  owner's declaration history. Record explicit retirements by owner in a
  reviewed append-only reservation file when shared owners arrive. Never infer
  removal from an omitted format, retired parent or an older alias snapshot. Recheck
  proposed assignments against trunk and stop on conflicts. A deleted member
  immediately replaced under the same ID and identical semantics needs human review.
- **Custom behavior.** A hand-written conversion can change while the descriptor
  stays identical. Require declared mapping evidence for covered formats, plus
  executable boundary vectors. Surface opaque behavior as unverified. Never count
  a passing sample as proof for all inputs.

## Implementation guardrails and verification

- Put the outer contract attribute before the codec. Have it request exactly
  one schema expansion through a renamed-safe contract re-export. Let the codec
  pass private mapping tokens to the final derive. Test the chosen order and
  issue actionable diagnostics for unsupported orders. An alias references
  metadata from its defining crate. Reject missing metadata at the alias.
- For JSON, resolve field policy once and use compiler-selected implementations
  for aliases. A non-copyable value handle still needs a completion check.
  Test preservation of the first failing child when custom code ignores a result.
  Start with typed causes satisfying `Error + 'static`. For borrowed causes,
  require an explicit conversion to an owned diagnostic before boxing.
- Include the [Heartbeat fixture](../../codecs/bitsandbytes/bnb/tests/serde_compat.rs)
  with JSON keys `device_id`, `uptime_s`, `errors` and binary bytes
  `0a 01 00 01 51 80 02`. Exercise a [media report](../../media/cli/src/report.rs)
  shape separately. Existing nulls, pretty printing and terminal escaping must
  survive any later migration. No consumer migration is part of this build.
- Follow [workspace CI selection](../CI.md). Register new packages, host fixtures,
  support files and dependency edges. For each Rust change run workspace formatting,
  focused tests and package Clippy with warnings denied. Exercise default, minimal
  and combined features as relevant. Cross-check runtime-only builds against
  `thumbv7em-none-eabi` and the declared MSRV. Verify host-only tooling stays off
  target dependency trees. Include downstream and pre-push gates per repository policy.
- Before release, fuzz malformed and incremental inputs. Compare equivalent
  semantics with existing libraries using fixed toolchains, fixture sizes and
  features. Record clean and incremental build time, binary size, allocations,
  throughput, peak duplicate storage and worst-case retry work. Include one-byte
  feeds and late failures. Establish baselines before setting regression budgets.

## Scope after the first milestone

Defer additional first-party formats, a facade, an IDL, registries, RPC,
cross-language generators, editable forwarding and heapless builds. Choose a
second format using a real interoperability fixture. Keep XML and bnb bridges
independently releasable. A common runtime visitor needs a demonstrated custom
mapping that benefits more than one format.

**Evidence from planning.** A second scratch Cargo consumer with three separate
stub macro packages compiled for `thumbv7em-none-eabi`. It renamed both direct
dependencies and omitted a direct schema dependency. Its contract macro placed
a re-exported diagnostic derive after the codec attribute. The codec passed a
marker without looking up contract. This covered one fixed attribute order.
Four small graph assertions covered cycles and directional
narrowing. Seven publication assertions covered immutable history, support
changes, stale output and concurrent versions. These checks establish
feasibility for those examples only. The planned crates and CI do not exist yet.
