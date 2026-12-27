# usdr — agent & contributor guide

> `CLAUDE.md` is a symlink to this file. Inherits `../../AGENTS.md` (devices) and the workspace-root `../../../AGENTS.md`.

A pure-Rust, Linux-first driver for the Wavelet Lab uSDR (`m2_lm6_1`), ported from libusdr and
compared with it operation for operation on a simulated board. It replaces the FFI crate
`bindings/usdr/`. The API is Rust-only: no production C runtime or C ABI compatibility, no
Python/Soapy, no legacy JSON/RPC adapters. The approved scope is all of functional libusdr:
the uSDR first, then every registered board family and the shared DSP, transport and service
capabilities, in PORTING.md's *Approved execution order*. The port is not complete, nothing
here is qualified on hardware, and no hardware qualification, release or publication is
authorized.

| Document | Read it |
|----------|---------|
| [PORTING.md](PORTING.md) | before you port, change or claim a capability, or call a difference from libusdr a bug. One row per capability: pinned C source, Rust owner, tests, status, divergences; then the roadmap and the acceptance loop. A row is one line of up to 16 KB, so search for the C function, `Device` method or test name and print around the match |
| [DESIGN.md](DESIGN.md) | to find which module owns something; before you move code between modules, touch the native USB handle, add a register type, or change the oracle's shims |
| `src/lib.rs` crate docs | for the board: chips and their buses, RX and TX paths, clocks, power order |

| Path | Crate | Role |
|------|-------|------|
| `.` | `usdr` | The driver |
| `sim/` | `usdr-sim` | Board model at libusdr's `ls_op` seam |
| `oracle/` | `usdr-oracle`, own workspace | Runs the vendored C libusdr and `usdr` over `sim` and compares them |
| `nostd-check/` | `usdr-nostd-check`, own workspace | Compiles the exact `src/portable` tree as `no_std + alloc` |
| `pcie/` | `usdr-pcie` | The `usdr_pcie_uram` driver's userspace interface; the only `unsafe` here |

## Layers

`Device` (`src/device.rs`) owns the `Board` (`src/board/`), which owns the `Bus`; chips
(`src/chips/`) and gateware (`src/fpga/`) borrow it per call; transports (`src/transport/`)
implement it. Each layer calls only the ones below it.

- **Sans-I/O machines on a caller-owned Mio reactor are the primary execution model.** The
  managed synchronous and asynchronous drivers are opt-in, over the same machines.
- **A sequence exists once.** Portable sequences (`src/portable/`) are hand-written explicit
  state machines (decided 2026-10-12, over async sequences) that the blocking `Board` and the
  native USB handle both run. One that attempts steps after a failure says so
  (`Sequence::attempts_after_failure`, pending owner review).
- **`src/portable/` stays portable.** Its imports stay within the tree, it uses core types and
  generic executor errors, and it owns no OS or runtime resource.
- **Chips know no board.** A chip driver is stateless and knows its registers and maths. Its
  only board knowledge is its `usdr()` constructor, whose doc cites the address's source.
  IDs and revisions stay with the chip's register values; setpoints and policy belong to
  `src/board/`.
- **Board code sleeps only through `Bus::sleep`**, and the thermal policy reads the sensor
  only through `Board`.
- **Nothing is powered before the thermal policy passes**, and no policy lifts the 110 °C hard
  stop.
- **The reactor never makes a USB call.** It registers, schedules and observes. Once attached,
  one worker owns every queue, syscall, cancellation (which can block in the kernel) and Drop.
  A race fix there is proven by a test that forces the interleaving (`Backend::publish`,
  `PollStep`); a stress loop is only a smoke check.
- **USB fails closed** on malformed replies, missing notifications, ambiguous control
  timeouts, partial blocks and failed transfers, and refuses to start while HWID says PCIe
  owns the interrupt routing. This is stricter than libusdr on purpose: do not bring back its
  routing-setup skip, sequence-gap resynchronization or discard-buffer/autorestart scheme,
  and do not claim an in-place retry through `Device` after a failed cancellation, which
  needs a reopen. An ordinary stream timeout is no failure: it leaves the transfers queued.
- Extract shared code only when concrete consumers justify it. SIMD sits beside its scalar
  kernel, which stays authoritative, and needs a scalar fallback, equivalence tests and a
  measured bottleneck. USB/PCIe and scheduling tuning stays in transports and executors.

## Parity with libusdr

- libusdr is the reference until hardware is available. Exercise a behaviour through the
  oracle against `sim` first, then match it.
- Every ported sequence gets a parity test in `oracle/tests/` that compares the Rust trace
  with libusdr's, operation for operation, on fresh boards.
- **Divergences are deliberate and scoped.** Whitelist one per test scenario, never by masking
  a register globally, and record it in the capability's PORTING.md row with the test that
  shows it. The thermal gate's sensor reads (`oracle/tests/common/thermal_gate.rs`), the
  band-crossing fix (`common/crossing.rs`), the baseband loop usdr leaves out
  (`common/baseband.rs`) and its refusals before any bus access are such divergences: read
  the row before you "fix" one.
- The sim models chips at register level and states every transport assumption, with its
  evidence, where it is encoded.
- The oracle assumes `USDR_BARE_DEV`, `USDR_IGNORE_TMP` and `USDR_FE_TYPE` are unset. Legacy
  environment variable spelling is not a compatibility requirement.
- AFE79xx-based DSDR is blocked on authorized register-sequence and profile evidence. A C
  plugin fallback is not permitted and never counts as a pure-Rust port.
- Portability is qualified per migrated operation. The fixture imports the exact production
  tree, instantiates its real macro and machine paths and passes `scripts/ci/portable.py`,
  with no copied algorithms or host stubs. Compiling for bare metal is not evidence of
  linking, allocation-free operation or hardware.

## Sources and licences

- Never edit `devices/vendor/libusdr/` by hand. Refresh it with
  `devices/vendor/vendor.sh <usdr-lib checkout>` at the commit in `devices/vendor/libusdr/PIN`,
  and bump the PIN in its own change.
- Port only MIT (or MIT-dual) upstream sources. The PCIe kernel module
  (`usdr_pcie_uram.c`) is GPL-2.0: copy nothing from it. Cite interface facts from the uAPI
  header (`pcie_uram_driver_if.h`, taken under MIT) or MIT userspace sources. Phrase a
  behavioural claim only the driver supports as observed interface behaviour, and list it in
  PORTING.md's provenance note.
- USB uses Linux's usbfs, with no uSDR kernel module. PCIe needs the external C
  `usdr_pcie_uram` module (ABI3), which the operator installs, builds and signs. Library code
  never installs or loads a module, or rewrites kernel or FPGA code, as a side effect.
- `unsafe` lives only in `usdr-pcie`'s `device.rs`; `usdr` keeps `#![forbid(unsafe_code)]`.
  `usdr-pcie` knows the driver's protocol and nothing of the board: layouts and register
  meanings stay in `usdr`.
- `sim` stays an unpublished crate, not a feature of the driver.

## Registers

DESIGN.md's *Register types* has the traits, the file layout and worked examples.

- Each chip has a `Reg` enum naming every address it touches, so no raw address appears. A
  vendor load spanning a chip's whole map is the one exception.
- Contents the driver interprets get a value type; opaque bytes stay `(Reg, u8)` writes.
- Names say what a register, field or variant does (`EnableConfig::rx_enabled`, not
  `TopEncfg::srxen`), and active-low bits get names that read true when set. Docs give the
  behaviour first, then the datasheet mnemonic, address or bits, reset value and units.
- Never invent a field the source does not document: keep such bits in a raw byte, with the
  reason in the doc. LMS6002D and Si5332 fields come from libusdr's register YAMLs, vendored
  beside the C. TI parts cite the datasheet by literature number and section.

## Verify

A change to `src/`, `sim/` or `pcie/` needs the driver **and** oracle groups: the oracle
compares all three with libusdr. A change to `src/portable/`, or to a shared crate it uses,
needs the portable group too. For `sdr-stream`, `sdr-cal`, `sdr-formats` or `sdr-gearbox`, also
run clippy and tests with `-p <crate>`.

```sh
# Driver, sim and PCIe interface
cargo clippy -p usdr -p usdr-sim -p usdr-pcie --all-targets && cargo test -p usdr -p usdr-sim -p usdr-pcie
cargo clippy -p usdr --all-targets --features pcie && cargo test -p usdr --features pcie
cargo clippy -p usdr --all-targets --all-features -- -D warnings && cargo test -p usdr --all-features
# Parity oracle: its own workspace, needs GCC as `CC`
cargo fmt --manifest-path devices/sdr/usdr/oracle/Cargo.toml -- --check
cargo clippy --manifest-path devices/sdr/usdr/oracle/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path devices/sdr/usdr/oracle/Cargo.toml
# hal, lp8758 and sdr-frontend
cargo clippy -p hal -p lp8758 --all-targets -- -D warnings && cargo clippy -p hal --features std --all-targets -- -D warnings
cargo test -p hal --features std && cargo test -p lp8758
cargo check -p hal -p lp8758 -p sdr-frontend --target thumbv7em-none-eabi
cargo clippy -p sdr-frontend --features std --all-targets -- -D warnings && cargo test -p sdr-frontend --features std
# Portable tree: its own workspace and committed lockfile
python3 scripts/ci/portable.py
cargo fmt --manifest-path devices/sdr/usdr/nostd-check/Cargo.toml -- --check
cargo clippy --manifest-path devices/sdr/usdr/nostd-check/Cargo.toml --locked --all-targets -- -D warnings
cargo test --manifest-path devices/sdr/usdr/nostd-check/Cargo.toml --locked
# Explicit local portability milestone; hosted cross-target qualification stays release-only.
cargo check --manifest-path devices/sdr/usdr/nostd-check/Cargo.toml --locked --target thumbv7em-none-eabi
# Opt-in hardware smoke: resets/claims only the explicitly selected USB port.
RSL_USDR_USB_PORT=1-2 cargo test -p usdr --features usb,mio --test usb_hardware -- --ignored
```

Regenerating the vendored subset also needs `python3` with PyYAML. Ordinary CI validates the
portable fixture on the host only; a release of a dependency cannot opt usdr into bare-metal
qualification.
