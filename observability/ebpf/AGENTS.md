# eBPF toolkit

The [workspace guide](../../AGENTS.md) applies. This unpublished crate owns
the reusable contracts, ring protocol and Linux adapters. The [crate
guide](README.md) describes the feature boundaries. BTF parsing belongs to
[the codec](../../codecs/btf/README.md). Keep application data formats and
deployment policy in consumers.

The default and `btf` builds use `core` and `alloc`. The `linux` feature
adds mappings and readiness. Only `aya` enables loading and attachment.
The [test commands](README.md#verification) use synthetic inputs. For ring
changes, check that no borrowed payload can outlive publication and that
dropping or rewinding a reader preserves unpublished data.
