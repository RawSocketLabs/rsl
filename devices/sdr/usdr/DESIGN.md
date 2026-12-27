# usdr — design

Which crate and module owns what, and how the parts fit. The rules for changing them are in
[AGENTS.md](AGENTS.md); each capability's status, evidence and divergences from libusdr are in
[PORTING.md](PORTING.md). What the board itself is made of is in `src/lib.rs`'s crate docs.

## Crates

| Path | Crate | Role |
|------|-------|------|
| `.` | `usdr` (unpublished until parity) | The driver |
| `sim/` | `usdr-sim` (unpublished, workspace member) | Board model at libusdr's `ls_op` seam: FPGA registers, SPI, I2C, virtual clock, op trace, the RX stream engine's blocks below it (16- and 12-bit packing of channel 0's I and Q, channel 1's on lanes 2 and 3, both, or lane 0 or 1 alone; with the sync unit, `sdr-stream-sim`'s model, `../stream/sim`), the original or extended TX core and its `PCIe`-driver buffer ring (`tx_*`, played packets in `tx_packets`; `sdr-stream-sim`'s model since 2026-10-19, shared with `xsdr-sim`), the sync unit shared by both, the RX DC estimator and an optional deterministic RF loopback for it (`with_loopback`: synthetic LO leakage and IQ imbalances, assumptions in `sim/src/loopback.rs`), the QSPI flash controller with a fake flash (opt-in, `with_flash`), optional front ends on I2C bus 1 (`SimBoard::with_front_end`; none by default; the boards' models, with the plain register file and TMP114 the board itself uses, are `sdr-frontend-sim`'s, `../frontend/sim`, shared with `xsdr-sim`), and a clock-measurement word tests load (`set_clock_measurement`; not modelled) |
| `oracle/` | `usdr-oracle` (unpublished, own workspace: compiles C) | Vendored libusdr (and four of its tools, `libusdr/tools/`: `usdr_flash.c`, `usdr_dm_create.c`, `usdr_dm_gpsdo.c`, `xmass_fwupd.c`) driving `sim` through `oracle/shim/sim_plugin.c`, one board per device of libusdr's multi-device aggregate (`bus=sim0:sim1:...`), and a fake XMASS device (`src/xmass.rs`) through `oracle/shim/xmass_fwupd.c`; libusdr's Verilator host bridge compiled whole by `oracle/shim/verilator.c` against a fake model |
| `nostd-check/` | `usdr-nostd-check` (unpublished, own workspace) | Exact-source portable-core compilation witness; no separate production driver or embedded executable |
| `pcie/` | `usdr-pcie` (unpublished, workspace member, Linux) | The `usdr_pcie_uram` driver's userspace interface: ioctls, the mapped BAR, DMA buffers, and its XMASS device (`/dev/xmassN`, `XmassDevice`). The only `unsafe` among the device crates (`usb` and `rawsock` under `transports/` have their own) |

## Execution

Sans-I/O state machines and an externally owned Mio reactor are the primary execution model;
managed synchronous/asynchronous drivers are opt-in. The USB I²C and register/SPI machines
run in the blocking bus, and feature `mio` exposes the unstable `NativeUsb`
(`UsbBus::into_native`, or `Device::into_native` from a powered device), whose generic
executor runs any portable sequence: the board's own (temperature, identity, reference
switch, power-up behind the thermal policy and power-down, sample rate, tuning, bandwidths,
gains, paths, the corrections and TX constant generator, the LO/IQ calibration, and a stream
group's create, start, mute, remap, throttle and stop on either channel or both and either
TX core, the RF chains' power, tuning and DC calibration included), so a board goes from
open to streaming with no blocking `Device`; plus the RX/TX streams at the transport,
`ManagedUsb`, a synchronous runner over it, and `AsyncUsb`, a runtime-free asynchronous one.
Generic USB offers bounded reap/filed-only completion primitives and an exclusive Mio
`Readiness` (`usb` feature `mio`), which `transport/usb/native` registers; cancellation
remains an owned-worker operation because the Linux discard ioctl can block. The worker is
supervised: a panic, a lost report or an idle hang-up ends the session with an event, and
the worker still releases the device. The private `src/portable` production tree is shared
unchanged with the `nostd-check/` fixture; the public driver remains std-dependent.

## Module map

- `src/device.rs`: `Device`, the public API. It owns the `Board`, and the `Board` owns the bus
  (before power-up, `Identified` does). Board methods use `self.bus`; chip drivers stay
  stateless and borrow `&mut dyn Bus` per call. The chains' `RxState` and `TxState` are in
  the board's portable `Radio` (`portable/radio/state.rs`).
- `src/stream.rs`: the stream group's public configuration and results (`StreamsConfig`,
  `RxConfig`, `TxConfig`, `WireFormat`, `HostFormat`, `SyncMode`, `StreamTime`,
  `RxMetadata`, `TxTelemetry`, `TxMute`, the sealed `HostSample` buffer elements). One
  device-owned group per PORTING.md's stream-handle decision; `board/stream.rs` runs the
  group and RX, `board/tx_stream.rs` TX; the stream engine's registers (RX DMA, front
  end, sync unit, TX core control) are `EngineSequence`, which the board and `NativeUsb`
  run, and its burst maths and burst-format word `BurstPlan`, both the shared
  `sdr-stream`'s (`../stream`, 2026-10-18: the LMS7 family's gateware has the same
  engine at the same addresses), re-exported by `portable/stream.rs` and
  `fpga/stream.rs`, which adds the uSDR's lanes and sample formats (`rx_lanes`); the
  original TX core's announcement words, status decoding and the TX create's gateware
  and block-size checks are `sdr-stream`'s too (2026-10-19, for the XSDR's TX streams),
  run over the bus by `fpga/tx_stream.rs`; `StreamsConfig::check_on` (`board/stream.rs`)
  the refusals before any I/O that the board and `NativeUsb`'s group both make, and `TxLaneUse`
  (`board/tx_stream.rs`) how a TX stream uses the core's lanes, which both keep.
- `src/multi.rs`: `MultiDevice`, libusdr's multi-device aggregate (`device/mdev.c`): a
  master and members, each a `Device`; settings broadcast through any `Device` method,
  one stream group across the devices (created stream by stream, started part by part
  with `Board::{check_streams, create_stream, start_parts, start_part, generate_sysref}`),
  and every call reporting each device's `Outcome` (`MultiError`), never claiming
  atomicity. It stays here until a second SDR driver needs an aggregate (then the
  device-independent part moves to `devices/sdr/`). `oracle/tests/multi_parity.rs`
  drives libusdr's aggregate over several sim boards (`Oracle::open_multi`).
- `src/thermal.rs`: the public thermal policy. `Device` applies it between
  `Board::identify` and power-up; it reads the sensor only through `Board`.
- `src/board/`: the `m2_lm6_1` board over a blocking bus. Its RF sequences (power-up and
  power-down, rate, tune, gains, paths, the RF chains' part of a stream's create and
  destroy) are portable machines (`src/portable/radio`), which `Board` runs with
  `Board::run_radio`/`run_script`, lending its `Radio` state and taking it back; the stream
  engine's are `portable/stream.rs`'s; the corrections and the TX constant generator are
  portable scripts (the LMS6002D's trims, `portable/fpga.rs`'s DSP-port words); the
  streaming that remains blocking code runs beside them. `board/board.rs` holds
  the `Board` struct (bus, `Radio`, the DSP corrections, reference, stream group, front
  end), its chips and supply setpoints as associated consts
  (`Board::CLOCK = Si5332::usdr()`, `Board::BOOST_VOLTAGE`, `Board::RAILS`). Each sequence
  file (`power.rs`, ...) adds an `impl Board` block.
  `board/calibration.rs` holds libusdr's LO-leakage and IQ-imbalance calibration
  (`usdr_calibrate`, `cal/cal_lo_iqimb.c`) as `Calibrate`, a sans-I/O machine over the
  board's other machines, `cal::search`'s resumable `Search2d` and the gateware's DC
  estimator (`fpga/dc_estimator.rs`'s `DcMeasure`, `ipblks/dc_estim.c`), which
  `Board::calibrate` and `NativeUsb::start_calibrate` both run; host-side, as its
  arithmetic needs libm; no streaming (`oracle/tests/calibration_parity.rs`).
- `src/chips/`: one module per chip. Each knows its own registers (`bnb` bitfields) and maths;
  the LMS6002D's register values, cache and operations are portable (`portable/lms6002d`),
  so `chips/lms6002d` keeps its docs. Where the uSDR wires a chip is an `at(addr)`
  constructor plus `usdr()`, whose doc cites the address source (datasheet fixed address or
  libusdr's `I2C_DEV_*`). A sequence is in `src/board/` until it migrates to a portable
  machine. A chip whose values a portable
  machine uses keeps its address map, value types and ID facts in `src/portable/<chip>/`
  (TPS6381x, Si5332, TMP114), or in a shared per-chip crate another driver needs too
  (LP8758: `lp8758`, re-exported as `src/portable/lp8758.rs`); `src/chips/<chip>/`
  then keeps the docs, address and driver.
- `src/cal/`: public calibration mathematics (`search`, `fit`), scalar and bit-exact with
  libusdr's `cal/opt_func.c` and `cal_filt.c` (`oracle/tests/cal_parity.rs`), the shared
  `sdr-cal`'s (`../cal`, 2026-10-19, for the XSDR's TX quality check) re-exported.
- `src/fpga/`: gateware registers: GPO/GPI, the DSP chains' configuration ports (`phy`;
  the port words and GPO words are portable, `portable/fpga.rs`, and the FIR tables the
  shared `sdr-gearbox`'s, `../gearbox`, 2026-10-21, for the XSDR's DUC/DDC), the RX stream
  engine (`stream`: front end, DMA, sync), the TX stream cores (`tx_stream`: the original
  and extended cores' announcements and status read over the bus, `sdr-stream`'s words
  and the extended core's announcement cache; its front-end
  commands and lane map are `portable/stream.rs`'s `EngineSequence`s), and
  the QSPI flash controller (`flash`: libusdr's `espi_flash.c`,
  plus the public `FlashId`, `FlashError` and `WriteOptions`).
- `src/flash/`: the public boot-flash maintenance API. `Flash` owns a bus of its own (no
  `Device`, nothing powered) and reads the ID and contents; erase and write sit on the
  separate `Programmer` from `Flash::programmer` (`flash.rs`). `image.rs` ports libusdr's
  gateware image header parser and slot check (`ipblks/xlnx_bitstream.c`: `ImageHeader`,
  `Image`, `Slot`), bus-free; `update.rs` its flash tool's update procedure
  (`tools/usdr_flash.c`: `Flash::boot_images`, `Programmer::{update_master,
  update_golden, erase_master}`), step for step. The module docs hold the recovery story.
  `oracle/tests/{image,flash_update}_parity.rs` check both against the compiled C.
- `src/frontend/`: public `usdr::frontend`, the boards libusdr probes on the M.2
  connector (`device/device_fe.c`, `device/ext_*`). The probe itself, every board's
  identification and bring-up with its controls (pciefe, XMASS, `SuperSync`,
  `SimpleSync`, exm2pe), the connector's GPIO core and the boards' chips (TCA6416,
  TCA9555, DACx0501, LMK5C33216, TMP114, AT24) are `sdr-frontend`'s
  (`../frontend`, 2026-10-18), shared with the XSDR and LSDr drivers; `frontend/mod.rs`
  re-exports its public types (`FrontEndSelection`, `FrontEndKind`, the `Pciefe*` and
  `Exm2peOptions` options, `XmassCalibrationPath`, `ClockPlanError`) and runs
  `Connector::probe`. `xmass_firmware.rs` (public) ports libusdr's
  `tools/xmass_fwupd.c`, the XMASS switch's firmware update, over `SwitchFlash`, the
  driver's four XMASS requests as a trait (implemented for `XmassDevice` in
  `transport/pcie.rs`); `oracle/tests/xmass_firmware_parity.rs` runs both against one fake
  device. `board/frontend.rs` runs the probe at the
  end of power-up, owns the `sdr_frontend::FrontEnd` that came up and routes the
  controls to it. Blocking code: the probes interleave
  GPIO-core writes with I2C transfers wider than the `Sequence` seam's one-register
  actions; why the native power-up still skips the probe, and the seam extension it
  would take, is PORTING.md's front-end row (*Native probe*). The LMK05318 is
  `lmk05318` (`devices/chips/lmk05318`, see `../../DESIGN.md`);
  `oracle/tests/lmk05318_parity.rs` compares its plans and staged registers with the C
  through `oracle/shim/lmk05318.c`, which needs GCC.
- `src/lowlevel.rs`: the public, unstable `Bus` seam, mirroring libusdr's `ls_op`: the shared
  `hal` crate's `Bus`, `BusError` and addresses, re-exported unchanged, plus
  usdr's own conversions into `BusError` (`usb_error` for `usb::Error`: `From`
  would be an orphan impl). The uSDR has one I2C core; its transports refuse any `I2cAddr`
  core but 0.
- `src/dsp/`: public `usdr::dsp`, libusdr's host sample conversions and channel
  (de)interleaving (`xdsp/conv.c` generic kernels, core-only scalar code), the shared
  `sdr-formats`'s (`../formats`, 2026-10-21, for the XSDR's and LimeSDR's streams)
  re-exported; `oracle/tests/conv_parity.rs` checks every converter against the compiled C.
  `window`, `fftad`, `rtsa` and `fm` port FFT windowing, log-power averaging, the RTSA
  histogram and FM quadrature (`oracle/tests/{fft,rtsa_fm}_parity.rs`).
- `src/dsp/{filter,trig,nco,sincos}.rs`: block FIR (`xdsp/filter.c`, `conv_filter.c` generic
  kernels), fixed-point sine (`trig.c`), the NCO (scalar port of `nco.c`'s SSSE3-only kernel) and
  float tone/chirp tables (`sincos_functions.c`; std `sinf`/`cosf`), checked by
  `oracle/tests/{filter,nco}_parity.rs` (the oracle builds `nco.c` with SSSE3 on x86).
  `sincos` also holds what libusdr's `usdr_dm_create` tool wires its TX test signals with
  (turns to phases, dBFS to gain, `Chirp::sweep`, complex fills, the `cf32` `ToneF32`),
  checked against the tool's own producer threads and TX loop by
  `oracle/tests/generator_parity.rs`; the tool's option policy is not ported.
- `src/discipline.rs`: public `usdr::discipline`, the oscillator discipline loop of
  libusdr's `usdr_dm_gpsdo` tool as a sans-I/O machine (`OscillatorDiscipline`): the caller
  reads the measurement, steps it with the time and writes and confirms the DAC code.
  `oracle/tests/gpsdo_parity.rs` runs the tool's own `main`; which gateware word carries the
  PPS count on the uSDR is unresolved (PORTING.md), so no `Device` method composes it.
- `src/transport/`: `Bus` implementations for hardware, in safe code. `pcie` (feature `pcie`,
  Linux) over `usdr-pcie`, with the uSDR's driver layout (`USDR_LAYOUT`); `usb` (feature
  `usb`, Linux) over the workspace's `usb` host queues; `verilator` (feature
  `verilator`, Linux) libusdr's Verilator host bridge to an external gateware model, a
  Unix socket plus a shared file read with positioned I/O (no mapping, so no `unsafe`),
  blocking on the calling thread, its divergences in its module docs;
  `oracle/tests/verilator_parity.rs` compares its bytes with libusdr's bridge against the
  fake model in `tests/common/verilator_peer.rs`. `window` is the
  register-window and pair-write access libusdr's PCIe and USB transports share.
- `src/portable/`: platform-independent addresses, the typed-register traits and the
  sequence seam (`address.rs`, `register.rs`, `sequence.rs`: thin re-exports of
  `hal`; I²C register reads/writes, FPGA register reads/writes and SPI32 with
  32-bit results, and waits, one action at a time), LP8758 values (`lp8758.rs`, re-exporting
  `lp8758`), TMP114 values/temperature operation, TPS6381x register values and the
  power-rail machine (`power.rs`), Si5332 register values, divider maths and clock machines
  (`si5332/sequence.rs`), the stream engine's register sequences (`stream.rs`), the
  LMS6002D's register values, cache, straight-line operations as `Script`s, PLL tuning
  and DC calibrations (`lms6002d/`), the gateware's GPO and DSP-port words, FIR loads,
  correction writes and constant generator (`fpga.rs`, on `sdr-gearbox`'s tables; the IQ terms'
  trigonometry stays host-side in `fpga/phy.rs`), `Script` (`script.rs`, a fixed action
  list), the board's RF state and composite machines (`radio/`: `Radio`; `run.rs`'s `Run` drives a
  composite's parts with libusdr's stop, carry-on-and-report and ignore failure
  policies; power, rate, tune, gain, path and stream parts), and USB framing plus the I²C
  and register/SPI state machines (`usb/`). Where a sequence attempts steps after a
  failure (`hal`'s `Sequence::attempts_after_failure`, added 2026-10-13, pending owner
  review), both executors run them and report the first failure. FPGA actions name
  registers as the `Bus` does (32 bits), so a sequence may name the stream engine's
  configuration space; each executor reaches it through its index window.
  `chips::register::run_sequence` wraps `hal`'s blocking executor and
  turns its `SequenceFailure` into `Error` through the accesses' shared `context()`
  decoding. The blocking path runs the same machine as the native one, through a small
  executor, and oracle parity proves it.
  Fixed-size machines do not allocate; the bnb dependency requires alloc. The native
  adapters preserve original bus errors and chip/read context.
- `src/chips/tmp114.rs` and `src/transport/usb/i2c.rs`: thin host/context adapters around
  those shared machines. `transport/usb/machine.rs` puts the I²C and register/SPI machines
  behind one transfer vocabulary; `UsbBus`'s register, SPI and I²C calls run them through
  one blocking pump. `execution_tests.rs` proves the same machines
  with fake Mio readiness, managed-thread sync/future observation and callbacks, alongside
  bounded synthetic RX loans. `native/` (feature `mio`; `NativeUsb` in `handle.rs`) runs the
  same machines, and any portable sequence of them with waits as caller deadlines, over
  `usb::Readiness` and endpoints 0x01/0x81/0x82. The worker also owns the readiness's Drop
  and cleanup. Retirement always completes, even when deregistration reports `NotFound`, and
  the adapter keeps the shared Waker open for the worker's final wake. `into_native` runs
  the identity sequence, holds the LMS6002D in reset and checks the TMP114 ID over the
  blocking bus, as `Board::identify` does, then carries the
  notification sequence, I²C table and operation identities over. `Device::into_native`
  (`UsbHandOver` in `bus.rs`) does the same from a powered device with no stream group,
  without I/O: the `Board` builds the session's `BoardState` (identity facts and chains,
  both chains' IQ corrections, the `Radio` RF state), the device adds its thermal policy,
  the `UsbBus` is reached through `Bus::as_any_mut` and left released
  (refused, keeping it, while it still holds a stream's endpoint), and the board stays
  powered under the handle. Notification transfers are sized as in the blocking bus
  and the pinned C (`IN_NTFY_SIZE`). Its streams (`handle/stream.rs`) run the blocking
  bus's `Rx`/`Tx` over `backend::Filed` queues, which take only completions a reap turn
  filed; the worker copies RX blocks out (at most `adapter::RX_BACKLOG` waiting) and
  cancels streams, and a send follows `TxDevice::send`'s order with its status read on the
  register machine. Its RF operations (`handle/radio.rs`) run the board's `portable::radio`
  machines on the session's `Radio` (a handed-over device's, or its own from
  `start_power_up`, which reads the TMP114 first and refuses at the thermal policy's
  start limit). Its stream group (`handle/group.rs`) creates, starts, readies, mutes,
  remaps (`TxLaneUse::remap`, as the board's), throttles and stops the engine with the
  board's own `EngineSequence`s and
  `Phy::{rx,tx}_create_writes` (the create's DSP-port writes, also `EngineSequence`s), the
  RF chains' create and stop parts, the TX gateware gate and the
  transport opens and closes, as steps of one operation; `native/window.rs` (`Windowed`)
  reaches configuration-space registers as `UsbBus` does (index, then data register).
  One operation command and one reap turn are outstanding at a time
  (`worker::MAILBOX`); a stream command past its deadline (`StreamCommand::deadline`)
  fails with a timeout and ends the session, as a worker stuck in the kernel; `poll`
  advances the operation before handing over an RX block.
  `managed.rs` (`ManagedUsb`) owns a `Poll` and drives a handle on the calling thread;
  `asynchronous.rs` (`AsyncUsb`) a reactor thread of its own behind futures woken through
  `core::task::Waker`. Its unit tests use a socket source, not usbfs; only the opt-in
  `usb_hardware` test reaches real queues. To force an interleaving, the fake backend holds
  a worker publication (`Backend::publish`) and a test-only hook runs between `poll`'s steps
  (`PollStep`), so a report lands exactly where the race needs it. Its corrections
  (`handle/correction.rs`) run the same scripts as the board's, its calibration
  (`handle/calibration.rs`) the board's `Calibrate`. A native power-up probes no front end;
  the front-end controls stay with the blocking device; browser integration remains open.
- `tests/common/sim_bus.rs`: `Bus` over the sim. The oracle's parity tests include it with
  `#[path]`.

## Register types

The rules are in AGENTS.md's *Registers*; this is how the types are built. The traits are
`hal`'s, through `src/portable/register.rs`; `src/chips/register.rs` adds blocking I2C access.

- A register whose contents the driver interprets gets a value type: a `bnb` bitfield, or a
  `BitEnum` with a catch-all for whole-byte values. It implements `Register`, or
  `IndexedRegister` when the chip repeats it per channel or output.
- Opaque bytes, such as undocumented registers and tuning constants, stay `(Reg, u8)` writes.
  The one raw `(address, value)` table is the LMK5C33216's whole-map load
  (`lmk5c33216_rom.h`), transcribed from the vendored header.
- 16-bit registers (TMP114) use `Reg` plus a value enum, without the traits.
- TI datasheets, by literature number: LP8758-E0 SNVSAC6B, TMP114 SNIS214E, TPS63810/11
  SLVSEK4C. Cite the section too.
- A chip whose register value types outgrow one file is a directory: `mod.rs` holds the chip
  docs, module declarations and re-exports; `<chip>.rs` the driver; the value types split by
  register group, plus any transport helper (the LMS6002D's `spi`). The LMS6002D splits by
  datasheet block (`top`, `pll`, `tx_rf`, `afe`, `lpf`, `rx_vga2`, `rx_fe`), each with its own
  `Reg`; registers several blocks repeat share a module and an index (`Pll`; `Lpf` for the
  filters' DAC bypass; `DcBlock` in `dc_cal` for the four DC-calibration engines). The I2C
  chips have one flat address space, so their single `Reg` sits in `reg.rs` and the value
  types split by function (Si5332: `state`, `input`, `divider`, `output`). The TMP114, with
  one value type, stays one file.

## Evidence and vendored sources

What the oracle compares beyond board traces, and what each shim replaces.

- **USB I²C:** the simple-I²C LUT/control sequence is checked against the actual C helpers in
  `oracle/tests/usb_i2c_parity.rs`; USB framing/router fixtures cite the same PIN.
- **USB RX:** `oracle/tests/usb_rx_parity.rs` compares payload/OOB and lifecycle against
  compiled, mechanically exported C helpers (`vendor.sh --usb-only` refreshes them, and the TX
  ones, without changing the PIN). It replaces only the host-buffer boundary, not C trailer
  parsing. Receive capacity exceeds the frame length so packet-aligned frames keep their
  terminating ZLP in the same transfer.
- **USB TX:** `oracle/tests/usb_tx_parity.rs` does the same: block limits, header bytes for
  full and partial blocks at every time and host format, and the throttled status reads, over
  a fake buffer and register boundary; libusdr's own `usb_async_start` statistics lines come
  along verbatim. It drives the same `TxDevice::send` sequence `UsbBus` runs. The bus seam's
  `TxCommit` says who announces a block: USB frames it, so the driver writes no push registers.
- **Tools:** four come along verbatim (`devices/vendor/libusdr/tools/`). `usdr_dm_create.c` and
  `usdr_dm_gpsdo.c` reach `oracle/shim/{dm_create,gpsdo}.c`, which compile each whole with its
  `main` renamed, the gpsdo shim redirecting the tool's I/O, set-up and clock by macro before
  including it. They and `sincos_functions.c` build with `-fwrapv`, so phases that wrap in
  signed C arithmetic compare with Rust's.
- **Verilator host bridge** (`libusdr/lib/lowlevel/verilator_ll/`): vendored verbatim but left
  out of `sources.txt`, as it does not build against the rest of libusdr at the PIN;
  `oracle/shim/verilator.c` includes it and adapts the three drifted calls by macro. Its
  notification words rest on the MIT `pcie_uram/pcie_events.rst`, since the kernel module is
  GPL-2.0 only.
- **Front ends:** the default `SimBoard` has nothing on its connector, so both drivers end the
  probe at the M.2-to-PCIe breakout without a DAC. The sim reports lock at once, which keeps
  both traces deterministic.
- **PCIe:** `oracle/tests/pcie_abi.rs` checks `usdr-pcie`'s ABI and the uSDR layout against the
  vendored header and libusdr's own layout; nothing else of it can run without hardware
  (`tests/pcie_hardware.rs` is `#[ignore]`d). Its `unsafe` is in `device.rs` (ioctls,
  mappings); the XMASS requests pair each opcode with the buffer the driver copies there
  (`device::xmass_requests`), and `xmass.rs` forbids `unsafe`.
