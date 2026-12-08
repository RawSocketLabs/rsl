# DNS builder and compression plan

Proposed for the DNS crate. The existing record helpers, string setters, default section counts and builder fixtures are the starting point.

```rust
let question = Question::builder().name_str("example.com")?.qtype(QType::A).build()?;
let message = Message::builder().header(header).questions(vec![question]).build()?;
message.validate()?;
```

## Builder contract

| Position | Confidence |
| --- | --- |
| Each DNS builder offers a validated default and an explicitly named structural build. Both return a result and enforce required fields and wire representation. | Firm |
| Use `build_as_specified()` for the second method. It honors explicit field choices even when they disagree semantically. | Firm |
| Literal and pointer labels are representable. Labels, names and messages share one `CompressionPolicy`. Known incompatible builder choices fail to compile. Policies supplied as data get typed runtime errors. | Firm |

For example, `record_builder.build_as_specified()?` preserves an explicitly supplied record type even when it disagrees with the RDATA. Required fields and wire limits still apply. Including that record in an ordinary `Message::builder()` build reports the mismatch when the message validates its children.

## Implementation order

1. **Establish the two build paths on one existing DNS type.** Start with `Record`. Share required-field resolution, defaults, alias normalization and representation checks between both methods. Have ordinary `build()` invoke the same semantic validator exposed for rechecking. Use a record's declared type and its RDATA as the first cross-field check. Exercise both the generated field builder and the existing data-first builder.

   Implemented for `Record`. Its two builders share field construction, alias normalization and wire-size checks. Ordinary `build()` calls `Record::validate()`, which returns a matchable `DnsError::RecordTypeMismatch`. A missing field retains its original `bnb::BuilderError` inside `DnsError::Builder`. DNS uses the existing `#[bin(no_builder)]` option here because the generated validation hook converts failures to text. Revisit shared generation when a second DNS type needs the same machinery.

2. **Model labels and keep logical names usable.** Support literal octets (including non-UTF-8) and a terminal message-relative pointer. Both build paths enforce literal lengths of 1–63 octets, a 14-bit pointer target, and terminal pointer placement. Root has zero labels. Provide builders for labels, pointers and names and keep string setters fallible. Specify how to inspect encoded labels separately from the resolved name used for dotted display, lookup and comparison. Keep equality and resolver question matching based on the resolved labels so compression metadata cannot change a match. Check callers of `Name::labels()` and `byte_len()` before changing their contracts. Resolved length and compressed wire length have different callers.

   Implemented for literals, pointers and standalone names. `NameBuilder::build()` yields a resolved `Name`. Its `build_as_specified()` yields an `EncodedName` that can retain a terminal pointer until message context is available. Decoded names expose their source spelling through `encoded_name()` and preserve resolved-label equality, hashing, and length. `Name::validate()` also checks values from the existing raw vector conversion. Message layout validation remains in step 4.

3. **Implement one policy composition rule.** Use `Allow` for optional compression, `LiteralOnly` to write a literal that later names may target, and `Never` to also exclude the suffix from later pointer targets. Combine field, message, name and label restrictions at use time. A child granting permission under a restrictive parent can still be written literally. An explicit pointer that requires a forbidden operation produces a typed conflict. Check every label in a candidate suffix, including suffixes containing a protected interior label.

   Keep compile-time state on builders where both choices are visible. Test that a statically literal-only name with an explicit pointer cannot call ordinary `build()`, in either setter order. Exercise the same conflict between a statically restricted message builder and a statically pointer-bearing name builder before either state is erased. Include passing examples for allowed combinations and a structural-build counterpart. Accept a runtime `CompressionPolicy` and already-built children through a fallible path that reports the same conflict with its location. Ordinary `Name` and `Message` values need no policy type parameters.

4. **Resolve pointers in the layout that owns their offsets.** A standalone name can check its own shape and policy. For a checked standalone pointer name, supply message layout to the builder or return a typed context-required error. A structural name can go directly into `Message::builder()` for final validation. During message validation, verify the intended target is a prior eligible label boundary, resolution terminates within the existing bounds, and the expanded name fits 255 octets. Root terminators count toward that limit.

   Share the layout calculation with encoding. Recheck offsets when section order, compression settings or mutable message fields change. Keep the current default uncompressed encoder and opt-in compressed encoder working for existing callers. For an explicit pointer in uncompressed output, render its resolved suffix literally. Preserve ordinary decode's resolved-name behavior and provide explicit inspection of encoded labels. Check RDATA field rules individually and keep `RDLENGTH` consistent with the bytes actually emitted.

5. **Apply the contract across DNS.** Cover `Label`, the pointer value, `Name`, `Question`, `Record` (both builder entry points), `Mx`, `Soa`, `Header` and `Message`. Include the bitfield builder for header `State` in the inventory. Keep simple enum variants and scalar setters usable directly. Validate pinned section counts against their sections at message scope and record lengths where encoded sizes are known. Include owner names, questions and structured name-bearing RDATA. Preserve opaque RDATA and existing convenience constructors. Update public exports, resolver setup, examples, fixtures and Rustdoc together.

6. **Prove the contract at its callers.** Add passing and compile-fail examples for static policies, table tests for dynamic composition, and paired tests showing which checks each build mode performs. Include root, non-UTF-8 labels, the length boundaries, pointer-only and literal-prefix names, target eligibility, message edits after construction, and compressed/uncompressed golden vectors. Exercise ordinary query and response fixtures through validated builders. Verify the DNS default and client-feature configurations, formatting and strict package Clippy. If the generator changes, run its builder and downstream compatibility checks as well.

Each implementation step should build and pass its focused tests on its own. The first checkpoint is the record builder and its paired tests, before changing the public name representation.
