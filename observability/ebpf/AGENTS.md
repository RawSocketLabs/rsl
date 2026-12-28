# eBPF toolkit

The [workspace guide](../../AGENTS.md) applies. This unpublished crate owns
the reusable contracts, ring protocol and Linux adapters. The [crate
guide](README.md) describes the feature boundaries. BTF parsing belongs to
[the codec](../../codecs/btf/README.md). Keep application data formats and
deployment policy in consumers.

The [macro crate](../ebpf-macros/src/lib.rs) holds the attributes and the `Plain`
derive. `producer` and the crate root re-export them. Test an expansion change
with [the starter tests](test_starter.py), which compile it for BPF.

Keep host contracts on `core` and `alloc`, and the default BPF target on
`core` alone. The `build` helper runs the separate kernel workspace.
`elf` owns offline linking. `linux` owns mappings and the test ring.
Only `loader` submits objects and attaches programs.

Use the [host tests](README.md#verification) for portable contracts, linker
fixtures and ring replay. For ring changes, check that no borrowed payload
can outlive publication and that dropping or rewinding a reader preserves
unpublished data. Exercise changes to the kernel ABI in the disposable
guest. Keep the bundled workload scoped to the test thread. The
[benchmark guide](benches/README.md) separates host and guest costs.
