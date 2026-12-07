# Workspace Rustdoc review inventory

The semantic review covers all 91 package manifests plus the fixtures owned by the detached `tools/rust-skills` workspace root, for 92 directories in total. It includes examples, benchmarks and tests. The inventory below preserves the counts from before the review. The per-package notes record the behavior checked against the source.

## Review criteria

- Public and private types: describe purpose and use, including relevant invariants and limitations.
- Named fields and variants: describe meaning, units, valid values, defaults and protocol constraints where applicable.
- Tuple payloads: count bare positions for review, but avoid duplicating a precise explanation already provided by the enclosing type or variant.
- Documented or attributed members: separate groups with one blank line; keep bare groups compact. A compact tuple variant payload that rustfmt requires inline is not a separate enum member.
- Review existing prose for incorrect or stale statements, not merely for the presence of a documentation attribute.

## Initial inventory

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

## Semantic review

The post-review syntax scan parsed all 1,632 tracked Rust files. Across 2,263 structs and 802 enums it found zero undocumented types, undocumented named fields or variants, and zero descriptions consisting solely of the identifier. Twenty-five macro sites required source inspection because their declarations are token trees before expansion. The single inline spacing exception described above remains.

The tuple review examined 1,382 unnamed positions in 1,215 enclosing declarations. Single-value wrappers use the enclosing description. Multi-operand calls and variants describe argument order, units and encoded representations where those affect interpretation.

The following notes give concrete examples of the semantic work in each directory. The scan measures documentation coverage. Accuracy was checked against implementations, consumers, tests and reference layouts. Workspace rustdoc built with warnings denied. The codec’s 63 negative fixtures retained the same 97 diagnostic headings after their source locations changed.

| Package directory | Evidence |
|---|---|
| `bindings/airspy` | Checked the callback batch length, queue drain order, overflow accounting, FFI serial-word order, opaque-handle traits and simulated worker lifetime. |
| `bindings/bladerf` | Traced requested and applied rates, bandwidth, optional gain writes and retained manual gain through configuration and retuning. Checked error round trips and recording fakes. |
| `bindings/bladerf/sys` | The build script generates declarations from the native header. The tracked Rust implementation extends the generated device-info type with a serial accessor. |
| `bindings/dsdcc` | Compared the bridge enums and decoder owner with the C++ wrapper and upstream decoder. Clarified mode selection, frame sync and station role. |
| `bindings/usdr` | Traced packet capacity through the Rust wrapper to the native receive guard. Clarified which side checks the buffer and the byte units in the error. |
| `codecs/bitsandbytes/bnb` | Compared cursor and frame-buffer positions, incremental shortfalls, retained input, commit-on-drop, dispatch error representations and mock transport behavior to implementation and component tests. Reviewed every benchmark declaration (including the macro-defined 72-bit fixture) against the actual bit layouts, decoder variants, and read limits. Also reviewed the 50 examples, positive integration fixtures and 63 negative fixtures against their use, asserted wire images or expected diagnostics. |
| `codecs/bitsandbytes/bnb-macros` | Matched parser and expansion fields to attribute grammar, backing storage, flag positions, layout, read/write direction, count prefixes, context argument binding and enum dispatch. Inspected quote-generated layout, builder and context declarations. |
| `codecs/bitsandbytes/bnb/nostd-check` | Checked the renamed dependency's closed and open enum conversions, reserved nibble and external count, incremental magic prefixes, nested aliases and validation against its no_std fixture. |
| `codecs/bitsandbytes/fuzz` | Checked both target models, including short and async fragment delivery, 8- and 16-bit count prefixes, recursive counts, cursor jumps, and channel/code dispatch. |
| `codecs/compression` | Reviewed compressor progress and flush semantics in the earlier codec contract review. |
| `codecs/error-correction` | Reviewed correction reporting and the fields holding the decoded result in the earlier codec contract review. |
| `crypto/aes-gcm-accel` | Checked the x86_64 capability proof against the two CPUID bits and the unsupported target against its uninhabited proof and unconditional None. |
| `crypto/core` | Checked public and private AEAD record numbering, size and context, nonce exhaustion, stored raw vs. prepared keys, field/point coordinate representations, digest partial blocks and lengths, and detached tags against implementation. Added vector input/output meanings across test suites and documented failure-injection sinks against their callbacks. Fixed AES-GCM module profile list and rustdoc table rendering. |
| `crypto/fuzz` | Verified collecting and rejecting sinks against their data/final callbacks, including zero-based failure indices and accepted output order. |
| `crypto/legacy` | Checked CBC state transitions, DES schedules and preserved key parity, Triple-DES key ordering, RC4 stream position, and MD5/SHA-1 length counters. Corrected PKCS1v1.5 table rendering. |
| `crypto/os-random` | Checked stateless source, error mapping and delegation to `getrandom::fill`. |
| `deps` | Checked the two-scalar Pod fixture against the re-exported slice cast and its expected field order. |
| `devices/chips/lmk05318` | APLL status index maps each PLL to its register. Clarified the planned APLL2 setting and disabled/LVCMOS pin states. |
| `devices/chips/lmk05318/sim` | set_lock and AfterReads tests distinguish the two modeled VCO status registers. |
| `devices/hal` | Recorder records failed calls before checking fail. EveryRead counts failed attempts. Documented the bus recorder and sequence fields. |
| `devices/sdr/cal` | best_phase and best_phase_and_period both construct Fit from the selected phase, period and error. |
| `devices/sdr/chips/lms7002m` | RX and TX enabled flags are cached selections used in subsequent power and path writes. Clarified both fields. |
| `devices/sdr/chips/lms7002m/sim` | Lms7002m reads and writes a register file with modeled comparator and loopback paths. |
| `devices/sdr/chips/lp8758` | Buck indexes the four distinct control register addresses through the typed register interface. |
| `devices/sdr/formats` | `Converter::new` bounds channel shapes and selects tails consumed by the conversion loop. |
| `devices/sdr/frontend` | `Board::admits` uses Connector to filter which boards can be probed. Fe1005000 requires the LSDr connector. |
| `devices/sdr/frontend/sim` | Dac80501 stores the supplied identification word at DEVID and ignores writes to that register. |
| `devices/sdr/gearbox` | `Factor::from_factor` rejects 3 because there is no corresponding 7-series table. |
| `devices/sdr/limesdr` | Documented required receive capacity and mock board state. Detector completion compares the zero-based poll index before incrementing. |
| `devices/sdr/limesdr/nostd-check` | `Board::reply` stores LMS writes and serves version and VCO comparator reads through its fake register file. |
| `devices/sdr/limesdr/oracle` | RecvNfo compared with stream_limesdr.c and dm_stream.h. Lost sample count is always zero in the pinned receiver. |
| `devices/sdr/limesdr/sim` | `SimBoard::with_reference_hz` models the reference detector and sleep_us advances virtual time. |
| `devices/sdr/lsdr` | `Device::open` accepts OpenOptions for board connection and probe behavior. |
| `devices/sdr/lsdr/nostd-check` | No locally declared structs/enums. The crate exercises the real portable modules through path imports. |
| `devices/sdr/lsdr/oracle` | Oracle owns libusdr’s simulated device and implements close and Drop. |
| `devices/sdr/lsdr/sim` | `SimBoard::new` distinguishes single ADC from dual ADC plus clock generator before probing. |
| `devices/sdr/rtlsdr` | Access wraps a borrowed USB port for register and I2C calls. |
| `devices/sdr/rtlsdr/sim` | `SimDongle::new` accepts Wiring to route control transfers to modeled registers. |
| `devices/sdr/stream` | Matched RxLanes selections to channel/component order. RunCommand values select immediate or timed transitions. |
| `devices/sdr/stream/sim` | RX engine decodes CMD_BURST_SAMPLES with count + 1 before generating burst samples and padding. Clarified the field. |
| `devices/sdr/usdr` | RX stream creation derives packet shape from the burst plan. Clarified sample count per channel. |
| `devices/sdr/usdr/nostd-check` | `RfBoard::new` zeros the LMS register file. Its real sequence harness supplies emulated side effects. |
| `devices/sdr/usdr/oracle` | StreamInfo C layout is populated through rx_stream_info. Demodulator seeds previous IQ at zero and d_mp from gain. |
| `devices/sdr/usdr/pcie` | Mapped ioctl fields to `BoardLayout::to_uapi`, `Device::i2c`, spi32 and `Dma::configure`. Clarified the byte counts and offsets returned by DMA configuration. |
| `devices/sdr/usdr/sim` | `SimBoard::new` accepts BoardRevision for the modeled HWID and corresponding board behavior. |
| `devices/sdr/xsdr` | RX creation validates packet size for each selected channel and records it alongside the block/burst shape. Clarified the field. |
| `devices/sdr/xsdr/nostd-check` | No locally declared structs/enums. The crate exercises the production portable modules. |
| `devices/sdr/xsdr/oracle` | Matched the shim command and four operand slots to From<Lms7002mCall> and its result array. |
| `devices/sdr/xsdr/sim` | Variant drives both HWID reporting and which model behavior `SimBoard::new` selects. |
| `devices/sync/pe_sync` | Open configures the clock tree and polls for lock. Explicit close powers off the board. |
| `devices/sync/pe_sync/nostd-check` | No locally declared structs/enums. The compile witness imports and exercises the production sequences. |
| `devices/sync/pe_sync/oracle` | The LMX request records are repr(C) inputs to the shim. Checked `Lmx1204Delay::CREATE` against the documented I/Q defaults. |
| `devices/sync/pe_sync/sim` | The I2cAddress constants route independent modeled chip instances by core, bus and slave address. |
| `pki/asn1` | Confirmed exact DER versus content slices, BIT STRING padding, region-relative cursor, nesting depth, canonical encoder and binary envelope fixture. |
| `pki/fuzz` | Confirmed root/decoy keys differ despite matching names, deterministic leaf signature and fixed revocation callback. |
| `pki/validation` | Confirmed leaf-to-anchor direction, validation instant, per-leaf policy, total candidate-check limit, inclusive path depth and issuer-key borrowing. |
| `pki/x509` | Checked signed DER versus outer certificate, key-usage bit storage, accepted GeneralName syntax, typed issuance profiles, and extension values versus OCTET STRING wrappers. |
| `protocols/application/cookie` | Cookie equality in `Jar::insert` uses name and path. `Cookie::matches_path` requires an exact match or slash boundary. |
| `protocols/application/dns` | Checked `Resolver::new`, query, exchange and TCP socket configuration. Compared QType/RType discriminants with the IANA DNS RR type registry. Reviewed first-occurrence behavior in `CompressionDict::record`. |
| `protocols/application/http1` | Traced request method, interim heads, limits, body framing and raw response bytes through the response and chunk decoders. |
| `protocols/application/rtltcp` | `Client::from_stream` consumes the greeting and retains its decoded tuner metadata alongside the sample and command socket. |
| `protocols/application/sangfor/atrust` | `Script::then` and then_fail queue expected gateway paths and corresponding replies in request order. |
| `protocols/application/sangfor/atrust-sig` | `NonceGenerator::from_state` maps zero to one and reduces modulo the Park–Miller modulus. Checked deterministic test sources. |
| `protocols/application/sangfor/atrust-wire` | Checked virtual address reply discriminants, IPv4 and IPv6 fields, and uninterpreted trailers. |
| `protocols/application/sangfor/fuzz` | Compared simulated read fragmentation, writes and terminal outcomes with `Node::read`, `Node::write` and run. Checked scripted login reply iteration. |
| `protocols/examples` | The three tracked Rust files contain no struct or enum declarations. |
| `protocols/link/arp` | Checked Operation's catch-all and the fixed-size hardware and protocol addresses of ArpPacket against its codec and constructor. |
| `protocols/link/ethernet` | Checked EthernetHeader field order and 14-byte size, and payload ownership in the composition wrapper. |
| `protocols/link/ethertype` | Compared known numeric registrations and unknown value preservation with the BitEnum declaration. |
| `protocols/network/icmp` | Checked echo identifier and sequence packing in IcmpHeader and variant payloads in IcmpMessage. |
| `protocols/network/ip` | Compared fragment flags, offset units and header-length units with bitfields and the options count expression. |
| `protocols/session/socks` | Checked client `Builder::new`, select, timeout and into_settings for configuration ownership, backend typestate and shared deadline. Traced backend state transitions, retained buffers, shutdown handles and session deadlines. |
| `protocols/session/socks/fuzz` | Traced Stream and Fragmented read bounds, the largest requested read and the interrupted-operation schedule. |
| `protocols/session/tls` | Compared signature scheme descriptions with registry enum and traced client queue compaction, connection state, key changes, and receive limits. |
| `protocols/system/netlink` | Compared native-endian header and attribute mirrors with public decoded types and traced per-socket correlation and generic-netlink family lookup. |
| `protocols/transport/tcp` | Compared data offset and options documentation with `TcpHeader::segment` and options_parsed. Corrected the claim that a structured options view was still pending. |
| `protocols/transport/udp` | Compared source port, length, saturation and checksum semantics with UdpHeader and its constructor. |
| `rsl` | Checked the facade and namespace tests. The crate re-exports feature-gated types and owns no local struct or enum declarations. |
| `tools/rust-skills` | Checked the three fixtures assigned to the detached workspace. The pipeline owns the sample sender and the worker consuming its receiver. |
| `tools/rust-skills/crates/xtask` | Compared adoption, catalog, provenance, evaluation and installation fields with the manifest parser, schema validators and adapter destination selection. |
| `tools/rust-skills/evals/core/borrowed-option-api/fixture` | Only a function and its rendering test. No struct or enum declarations. |
| `tools/rust-skills/evals/core/invalid-state-modeling/fixture` | Compared settlement fields with pending, settle, fail and statement rendering. The fixture deliberately models the fields independently. |
| `tools/rust-skills/evals/core/mutable-option-slot/fixture` | Only an Option-taking function and its test. No struct or enum declarations. |
| `tools/rust-skills/evals/core/protocol-parser/fixture` | Checked the kind octet and owned payload against the big-endian length prefix. |
| `tools/rust-skills/evals/core/readability-with-rationale/fixture` | Matched each rejection to its admission predicate and the pending-item limit. |
| `tools/rust-skills/evals/core/reusable-vec-buffer/fixture` | Checked that beginning a block clears stored samples while retaining the allocation. |
| `tools/rust-skills/evals/core/shared-frozen-sequence/fixture` | Checked ownership of coefficients and slice access against plan construction and cloning. |
| `tools/rust-skills/evals/core/unnecessary-clone/fixture` | Only the channel submission function and its test. No struct or enum declarations. |
| `transports/rawsock` | Compared Loopback fields with send_raw, recv_raw and sent. Reads consume one queued packet and retain the send history. |
| `transports/usb` | Checked control setup fields, URB initialization, conditional driver detachment, and the dispatcher test synchronization state. |
| `types/rfus` | Checked units, parsing, serialization and tuple wrappers in the earlier value-type review. |
| `types/uri` | Checked parser and byte-set representations in the earlier value-type review. |
