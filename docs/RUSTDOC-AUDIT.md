# Workspace Rustdoc review inventory

This snapshot records the initial workspace-wide inventory after the mechanical member-spacing pass and the `rfus` and `uri` documentation review. It covers tracked Rust source, examples, tests, and detached workspaces.

## Review criteria

- Public and private types: describe purpose and use, including relevant invariants and limitations.
- Named fields and variants: describe meaning, units, valid values, defaults and protocol constraints where applicable.
- Tuple payloads: count bare positions for review, but avoid duplicating a precise explanation already provided by the enclosing type or variant.
- Documented or attributed members: separate groups with one blank line; keep bare groups compact. A compact tuple variant payload that rustfmt requires inline is not a separate enum member.
- Review existing prose for incorrect or stale statements, not merely for the presence of a documentation attribute.

## Findings

A syntax-tree scan parsed all tracked Rust files with no parse errors. It detects missing doc attributes, missing or excess member separators, and documentation consisting solely of the identifier. Macro-token declarations are candidates for separate inspection; they are not expanded. This is an inventory of candidates, not a claim of completed semantic review.

The mechanical pass fixed 4,585 missing separators and two inline named-variant field separators. The compiler-diagnostic fixtures affected by line changes were regenerated and their compile-fail tests passed. One compact tuple payload is left inline to conform to rustfmt.

| Package directory | Files | Structs | Enums | Undocumented types | Undocumented named members | Bare tuple payloads | Name-only docs | Inline spacing | Macro candidates |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `bindings/airspy` | 7 | 14 | 2 | 0 | 17 | 2 | 0 | 0 | 0 |
| `bindings/bladerf` | 4 | 7 | 10 | 8 | 56 | 19 | 3 | 0 | 0 |
| `bindings/bladerf/sys` | 2 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `bindings/dsdcc` | 2 | 1 | 3 | 4 | 41 | 0 | 0 | 0 | 0 |
| `bindings/usdr` | 2 | 1 | 1 | 0 | 3 | 1 | 0 | 0 | 0 |
| `codecs/bitsandbytes/bnb` | 254 | 707 | 189 | 651 | 2121 | 273 | 0 | 1 | 11 |
| `codecs/bitsandbytes/bnb-macros` | 37 | 23 | 11 | 3 | 62 | 24 | 0 | 0 | 5 |
| `codecs/bitsandbytes/bnb/nostd-check` | 1 | 5 | 5 | 7 | 19 | 2 | 0 | 0 | 0 |
| `codecs/bitsandbytes/fuzz` | 2 | 17 | 4 | 4 | 53 | 6 | 0 | 0 | 0 |
| `codecs/compression` | 1 | 1 | 1 | 0 | 0 | 0 | 0 | 0 | 0 |
| `codecs/error-correction` | 1 | 1 | 1 | 0 | 2 | 0 | 0 | 0 | 0 |
| `crypto/aes-gcm-accel` | 3 | 1 | 1 | 0 | 0 | 1 | 0 | 0 | 0 |
| `crypto/core` | 257 | 180 | 6 | 25 | 328 | 38 | 0 | 0 | 0 |
| `crypto/fuzz` | 5 | 4 | 0 | 4 | 7 | 0 | 0 | 0 | 0 |
| `crypto/legacy` | 27 | 20 | 0 | 4 | 24 | 6 | 0 | 0 | 0 |
| `crypto/os-random` | 1 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `deps` | 2 | 1 | 0 | 1 | 2 | 0 | 0 | 0 | 0 |
| `devices/chips/lmk05318` | 10 | 46 | 21 | 0 | 0 | 7 | 6 | 0 | 0 |
| `devices/chips/lmk05318/sim` | 1 | 1 | 2 | 0 | 0 | 1 | 0 | 0 | 0 |
| `devices/hal` | 5 | 5 | 8 | 0 | 9 | 13 | 0 | 0 | 0 |
| `devices/sdr/cal` | 3 | 7 | 6 | 0 | 0 | 3 | 0 | 0 | 0 |
| `devices/sdr/chips/lms7002m` | 34 | 99 | 54 | 0 | 0 | 72 | 2 | 0 | 0 |
| `devices/sdr/chips/lms7002m/sim` | 3 | 8 | 0 | 0 | 0 | 1 | 0 | 0 | 0 |
| `devices/sdr/chips/lp8758` | 5 | 4 | 2 | 0 | 0 | 1 | 0 | 0 | 0 |
| `devices/sdr/formats` | 4 | 3 | 5 | 0 | 0 | 0 | 0 | 0 | 0 |
| `devices/sdr/frontend` | 25 | 38 | 38 | 0 | 0 | 37 | 0 | 0 | 0 |
| `devices/sdr/frontend/sim` | 8 | 7 | 2 | 0 | 0 | 1 | 0 | 0 | 0 |
| `devices/sdr/gearbox` | 2 | 0 | 2 | 0 | 0 | 0 | 0 | 0 | 0 |
| `devices/sdr/limesdr` | 24 | 19 | 14 | 0 | 6 | 34 | 1 | 0 | 0 |
| `devices/sdr/limesdr/nostd-check` | 1 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `devices/sdr/limesdr/oracle` | 9 | 9 | 3 | 0 | 7 | 17 | 0 | 0 | 0 |
| `devices/sdr/limesdr/sim` | 4 | 3 | 2 | 0 | 0 | 3 | 0 | 0 | 0 |
| `devices/sdr/lsdr` | 28 | 28 | 10 | 0 | 0 | 8 | 0 | 0 | 0 |
| `devices/sdr/lsdr/nostd-check` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `devices/sdr/lsdr/oracle` | 9 | 6 | 2 | 0 | 0 | 5 | 0 | 0 | 0 |
| `devices/sdr/lsdr/sim` | 12 | 12 | 5 | 0 | 0 | 4 | 0 | 0 | 0 |
| `devices/sdr/rtlsdr` | 30 | 28 | 5 | 0 | 0 | 14 | 0 | 0 | 1 |
| `devices/sdr/rtlsdr/sim` | 5 | 10 | 7 | 0 | 0 | 5 | 0 | 0 | 0 |
| `devices/sdr/stream` | 4 | 14 | 9 | 0 | 0 | 1 | 8 | 0 | 0 |
| `devices/sdr/stream/sim` | 4 | 5 | 2 | 0 | 0 | 1 | 1 | 0 | 0 |
| `devices/sdr/usdr` | 160 | 275 | 156 | 0 | 71 | 229 | 9 | 0 | 7 |
| `devices/sdr/usdr/nostd-check` | 1 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `devices/sdr/usdr/oracle` | 58 | 73 | 18 | 0 | 41 | 103 | 13 | 0 | 0 |
| `devices/sdr/usdr/pcie` | 6 | 19 | 2 | 0 | 46 | 7 | 0 | 0 | 0 |
| `devices/sdr/usdr/sim` | 8 | 16 | 3 | 0 | 0 | 2 | 0 | 0 | 0 |
| `devices/sdr/xsdr` | 39 | 43 | 34 | 0 | 0 | 78 | 1 | 0 | 0 |
| `devices/sdr/xsdr/nostd-check` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `devices/sdr/xsdr/oracle` | 18 | 11 | 9 | 0 | 6 | 140 | 0 | 0 | 0 |
| `devices/sdr/xsdr/sim` | 8 | 6 | 4 | 0 | 0 | 1 | 0 | 0 | 0 |
| `devices/sync/pe_sync` | 38 | 82 | 27 | 0 | 2 | 27 | 8 | 0 | 0 |
| `devices/sync/pe_sync/nostd-check` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `devices/sync/pe_sync/oracle` | 7 | 7 | 1 | 0 | 0 | 0 | 15 | 0 | 0 |
| `devices/sync/pe_sync/sim` | 12 | 5 | 3 | 0 | 0 | 1 | 0 | 0 | 0 |
| `pki/asn1` | 1 | 8 | 2 | 1 | 10 | 1 | 0 | 0 | 0 |
| `pki/fuzz` | 3 | 2 | 0 | 2 | 3 | 1 | 0 | 0 | 0 |
| `pki/validation` | 3 | 14 | 6 | 0 | 16 | 5 | 0 | 0 | 0 |
| `pki/x509` | 3 | 26 | 9 | 1 | 49 | 22 | 2 | 0 | 0 |
| `protocols/application/cookie` | 6 | 2 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `protocols/application/dns` | 18 | 11 | 9 | 1 | 76 | 22 | 3 | 0 | 0 |
| `protocols/application/http1` | 18 | 11 | 5 | 0 | 24 | 10 | 0 | 0 | 0 |
| `protocols/application/rtltcp` | 7 | 3 | 2 | 0 | 2 | 6 | 0 | 0 | 0 |
| `protocols/application/sangfor/atrust` | 64 | 60 | 15 | 0 | 1 | 24 | 0 | 0 | 0 |
| `protocols/application/sangfor/atrust-sig` | 12 | 6 | 1 | 2 | 1 | 6 | 0 | 0 | 0 |
| `protocols/application/sangfor/atrust-wire` | 9 | 8 | 2 | 0 | 0 | 1 | 1 | 0 | 0 |
| `protocols/application/sangfor/fuzz` | 9 | 4 | 0 | 0 | 8 | 1 | 0 | 0 | 0 |
| `protocols/examples` | 3 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `protocols/link/arp` | 6 | 1 | 1 | 0 | 0 | 1 | 0 | 0 | 0 |
| `protocols/link/ethernet` | 6 | 2 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `protocols/link/ethertype` | 2 | 0 | 1 | 0 | 0 | 1 | 1 | 0 | 0 |
| `protocols/network/icmp` | 7 | 2 | 1 | 0 | 0 | 0 | 0 | 0 | 0 |
| `protocols/network/ip` | 6 | 4 | 0 | 0 | 0 | 0 | 3 | 0 | 0 |
| `protocols/session/socks` | 122 | 82 | 22 | 21 | 207 | 20 | 0 | 0 | 0 |
| `protocols/session/socks/fuzz` | 2 | 2 | 0 | 2 | 6 | 0 | 0 | 0 | 0 |
| `protocols/session/tls` | 53 | 41 | 16 | 2 | 54 | 28 | 2 | 0 | 0 |
| `protocols/system/netlink` | 6 | 24 | 2 | 6 | 24 | 7 | 0 | 0 | 0 |
| `protocols/transport/tcp` | 9 | 3 | 1 | 0 | 0 | 3 | 0 | 0 | 0 |
| `protocols/transport/udp` | 7 | 2 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `rsl` | 2 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `tools/rust-skills` | 3 | 1 | 0 | 1 | 2 | 0 | 0 | 0 | 0 |
| `tools/rust-skills/crates/xtask` | 2 | 11 | 2 | 13 | 84 | 1 | 0 | 0 | 0 |
| `tools/rust-skills/evals/core/borrowed-option-api/fixture` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `tools/rust-skills/evals/core/invalid-state-modeling/fixture` | 1 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `tools/rust-skills/evals/core/mutable-option-slot/fixture` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `tools/rust-skills/evals/core/protocol-parser/fixture` | 1 | 1 | 0 | 1 | 2 | 0 | 0 | 0 | 0 |
| `tools/rust-skills/evals/core/readability-with-rationale/fixture` | 1 | 1 | 1 | 2 | 5 | 0 | 0 | 0 | 0 |
| `tools/rust-skills/evals/core/reusable-vec-buffer/fixture` | 1 | 1 | 0 | 1 | 1 | 0 | 0 | 0 | 0 |
| `tools/rust-skills/evals/core/shared-frozen-sequence/fixture` | 1 | 1 | 0 | 1 | 1 | 0 | 0 | 0 | 0 |
| `tools/rust-skills/evals/core/unnecessary-clone/fixture` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `transports/rawsock` | 20 | 11 | 2 | 3 | 19 | 1 | 0 | 0 | 0 |
| `transports/usb` | 10 | 27 | 4 | 1 | 19 | 13 | 0 | 0 | 0 |
| `types/rfus` | 6 | 13 | 7 | 0 | 0 | 19 | 0 | 0 | 1 |
| `types/uri` | 3 | 2 | 1 | 0 | 0 | 1 | 0 | 0 | 0 |
| **Total** | 1632 | 2263 | 802 | 772 | 3537 | 1382 | 79 | 1 | 25 |

## Semantic review status

- `types/rfus` and `types/uri`: reviewed type and member documentation; improved parser, serialization, test helper and byte-set descriptions. Bare tuple positions in these crates are covered by their enclosing type or variant documentation.
- `codecs/compression` and `codecs/error-correction`: reviewed the contract types, progress and correction reporting; documented the private `Decoded` fields.
- Remaining packages: inventoried; semantic review pending. Prioritize production/public types, then private state and configuration types, then test and fixture types. Use crate-level guidance and actual implementation semantics rather than generated prose.

Keep semantic changes separate from mechanical formatting and verify each affected crate with appropriate documentation checks.
