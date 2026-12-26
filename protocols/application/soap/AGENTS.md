# application/soap

SOAP 1.2 Part 1, second edition (27 April 2007), §§2, 5 and 6.
refcheck protocol name `soap12-part1`.

> Canonical agent guide. `CLAUDE.md` is a symlink to this file. The
> [workspace](../../../AGENTS.md) and [protocol](../../AGENTS.md) guides apply.

## Status

Unpublished ultimate receiver for complete SOAP 1.2 document/literal
replies. The [design](DESIGN.md) records the driver contract and the
intentional restrictions on the general SOAP processing model.

## Architecture

- `src/lib.rs` defines the receiver, typed headers and the reply decision.
  `src/error.rs` separates local rejections from remote faults.
- `src/wire.rs` owns structural checks and expanded-name dispatch.
  `src/wire/header.rs` identifies every mandatory block before invoking a
  service decoder. Its extra cursor stops at the end of Header.
  `src/wire/profile.rs` handles XML document and encoding restrictions.
- `src/fault.rs` decodes the standard fault structure. Each code resolves in
  the scope of its own Value element. `src/uri.rs` checks identifier syntax.

## Features and transport

Rust 1.100, `no_std` with `alloc`, no unsafe code, I/O or feature flags.
The only runtime dependency is the workspace XML codec with default
features disabled. Only the service models in tests, examples and the
benchmark need XML derives. The caller supplies the framed bytes.

## Raw and checked paths

This layer is a checked receiver. The original bytes remain available
to the caller. Use `xml::Reader` and `xml::Writer` for arbitrary XML and
byte edits for deliberately malformed fixtures. Keep the protocol
restrictions here. XML syntax, namespaces and resource budgets belong in
the codec. No service callback may commit during parsing.

## Entry points

`soap::decode` assumes the standard roles. `Receiver::decode_with` accepts
service header models and a synchronous check. `Reply::checked` applies
the service response validator. The [guide](README.md) is the crate's
rustdoc. The [telemetry example](examples/soap_telemetry/main.rs) shares its
model with the end-to-end tests and benchmark.

## Testing

Run `cargo test -p soap`, `cargo run -p soap --example soap_telemetry` and
`cargo clippy -p soap --all-targets -- -D warnings` for local changes.
The `contract` suite exercises the report, fault, large batch and commit
boundary. `headers`, `profile` and `faults` isolate processing rules,
namespace and resource regressions. Keep the suite offline and deterministic.
Use [the benchmark](BENCHMARKS.md) for changes to the hot path.

## Scope

No HTTP binding, intermediary forwarding, WSDL or XSD engine, attachment
resolution, signing, or implicit service validation. Keep document limits
active for skipped XML and subcode recursion independently bounded.
