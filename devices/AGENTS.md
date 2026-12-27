# devices — agent & contributor guide

> `CLAUDE.md` is a symlink to this file. Inherits the workspace-root `../AGENTS.md`; each
> driver carries its own `AGENTS.md` with driver-specific detail. Shared crates carry no
> `AGENTS.md`: the Layout table and Layout rules are their guide, their crate docs their detail.

**What this is.** Pure-Rust drivers for hardware, grouped by kind: `devices/<kind>/<device>`,
for example `sdr/usdr`. A driver's simulator, oracle and driver-interface crates live inside
its directory (`sdr/usdr/{sim,pcie,oracle}`). All of them are unpublished.

## Layout

What a driver supports is in its own `AGENTS.md` and `PORTING.md`. Which chips and shared
crates sit where, and why and when each moved, is in [DESIGN.md](DESIGN.md): read it before
you move code between crates or port an LMS7002M function.

| Path | Crate(s) | What it is |
|------|----------|------------|
| `sdr/usdr/` | `usdr`, `usdr-sim`, `usdr-pcie`, `usdr-oracle`, `usdr-nostd-check` | uSDR driver, board simulator, PCIe driver interface, libusdr parity oracle (own workspace: compiles the vendored C) and `no_std` portable-tree witness (own workspace) |
| `sdr/xsdr/` | `xsdr`, `xsdr-sim`, `xsdr-oracle`, `xsdr-nostd-check` | LMS7 family driver (XSDR, XTRX); the others as above |
| `sdr/lsdr/` | `lsdr`, `lsdr-sim`, `lsdr-oracle`, `lsdr-nostd-check` | LSDr driver, a receive-only ADC board |
| `sdr/limesdr/` | `limesdr`, `limesdr-sim`, `limesdr-oracle`, `limesdr-nostd-check` | LimeSDR-mini driver; no FT601 transport yet |
| `sdr/rtlsdr/` | `rtlsdr`, `rtlsdr-sim` | **Clean-room** RTL2832U driver, no oracle. Read the licensing rule in its `AGENTS.md` before you look at any RTL-SDR source |
| `sync/pe_sync/` | `pe-sync`, `pe-sync-sim`, `pe-sync-oracle`, `pe-sync-nostd-check` | PE_SYNC clock-distribution board driver |
| `hal/` | `hal` | The seam every driver shares: bus addresses, typed registers, portable `Sequence`s; `Bus`, `BusError` and the blocking executor behind `std` |
| `chips/lmk05318/` | `lmk05318`, `lmk05318-sim` (`sim/`) | LMK05318 registers, frequency plans and blocking driver (feature `std`), for `sdr-frontend` and PE_SYNC |
| `sdr/chips/lms7002m/` | `lms7002m`, `lms7002m-sim` (`sim/`) | LMS7002M registers and chip sequences, for the XSDR and LimeSDR |
| `sdr/chips/lp8758/` | `lp8758` | LP8758 PMIC registers |
| `sdr/frontend/` | `sdr-frontend`, `sdr-frontend-sim` (`sim/`) | libusdr's front-end board probe, bring-ups and controls, for the uSDR, XSDR and LSDr; the sim holds the M.2 boards |
| `sdr/stream/` | `sdr-stream`, `sdr-stream-sim` (`sim/`) | The FPGA stream engine's sequences and burst arithmetic, shared by the uSDR and LMS7 gateware |
| `sdr/gearbox/` | `sdr-gearbox` | libusdr's FPGA FIR gearbox tables |
| `sdr/formats/` | `sdr-formats` | libusdr's host sample-format conversions |
| `sdr/cal/` | `sdr-cal` | libusdr's calibration mathematics (needs `std`) |
| `vendor/` | none | `libusdr/`, the vendored C every oracle compiles, and `vendor.sh`, its refresh script |

## Layout rules

- A new driver goes under the kind it is (`sdr/`, `sync/`); add a kind when the first device
  of it arrives. A crate is named for its device (`usdr`, `usdr-sim`), independent of the
  path, with no `rsl-` prefix.
- **Share code once a second driver needs it, not before.** Until then it stays in its first
  driver, chip code in `src/portable/<chip>.rs`. It then moves to:

  | Used by | Goes to |
  |---------|---------|
  | several drivers of one kind | `devices/<kind>/` |
  | several drivers of one kind, one chip's code | `devices/<kind>/chips/<chip>/` |
  | front-end boards only, one chip's code | `devices/sdr/frontend/src/chips/`, until a driver needs the chip directly |
  | drivers of more than one kind, one chip's code | `devices/chips/<chip>/` |
  | every kind's drivers | `devices/hal` |

  The driver keeps its old paths by re-exporting what moved. Record the move in DESIGN.md.
- **What stays in the driver:** board wiring, setpoints and board sequences; which logical
  channel rides which lanes; the formats a stream offers and its buffer element types; the RF
  side of a stream; its own loader where write targets and gaps differ.
- A chip crate holds the chip's register values and identity facts. It may also hold the
  chip's own operations when they are the vendor library's chip-driver code and know no
  board: as sans-I/O sequences, or, where the `Sequence` seam cannot express them, as
  blocking code over `hal`'s `Bus` behind a `std` feature the `no_std` witnesses leave off,
  with its own error each driver maps.
- A shared crate's sim model sits beside it (`<crate>/sim`), shared by the sims whose
  connector admits it. A board only one driver admits or reaches keeps its model in that
  driver's sim.
- `hal` is `no_std` (std items behind feature `std`), knows no board, chip or transport
  crate, and depends on nothing owned. Board-specific limits (which I2C cores or buses exist)
  stay in the driver's transports.
- Vendored vendor-library C lives under `devices/vendor/`, not inside one oracle: there is
  one libusdr tree and one PIN (`vendor/libusdr/PIN`), compiled by every oracle by relative
  path. Never edit it by hand; refresh it with `vendor/vendor.sh`, and bump the PIN in its
  own change.
- Transports any device can use (raw sockets, USB) are not devices: they live under
  `transports/` at the workspace root (`transports/rawsock`, `transports/usb`), and drivers
  depend on them.
- FFI crates wrapping a vendor's C library stay excluded under `bindings/` (`bindings/usdr/`,
  crate `usdr-ffi`).
