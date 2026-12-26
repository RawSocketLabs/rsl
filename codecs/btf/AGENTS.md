# Borrowed Linux BTF layouts

The [workspace guide](../../AGENTS.md) applies. This unpublished codec reads raw,
standalone sections in memory. It borrows type and string data and owns two compact
indexes. The library has no runtime dependencies, I/O or unsafe code.

The [study](../../docs/btf-study.md) explains the chosen API and format profile.
The [crate guide](README.md) describes the validation boundary. The integration
tests under `tests/it` cover byte-level contracts independently of system headers.
Run `cargo test -p btf` from the workspace root.

The [external comparison](benches/external/README.md) builds its own tools in a
temporary directory. Neither reference reader belongs in the library's dependency
graph. Kernel snapshots and timing output stay outside the checkout.
