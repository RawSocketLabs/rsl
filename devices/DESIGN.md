# devices — design

Which chips and shared crates sit where, and why and when each moved. The rules for placing
code are in [AGENTS.md](AGENTS.md).

## Where chip code sits

- **In one driver.** The LSDr's TPS6594, Si549, ADS42LBx9 and LMK04832 sit in `lsdr`
  (2026-10-12; libusdr uses them on no other board), and PE_SYNC's LMX2820, LMX1204, LMX1214
  and LMK1D1208I sit in `pe-sync` (2026-10-13; likewise).
- **In `sdr-frontend`.** The chips only front-end boards carry (TCA6416, TCA9555, `DACx0501`,
  LMK5C33216, AT24, and a small TMP114) sit there until a driver needs one directly. The
  XTRX's DAC80501 trim would move that chip to `sdr/chips/dac80501`, and its sim model, now
  `sdr-frontend-sim`'s beside `xsdr-sim`'s own, to `sdr/chips/dac80501/sim`.
- **In a chip crate of one kind.** `sdr/chips/lp8758` (`lp8758`, `no_std`, on `hal` and `bnb`)
  and `sdr/chips/lms7002m`, whose `sim/` is the LMS7002M model the XSDR and LimeSDR sims share
  (with its receive DC over an RF loop).
- **In a chip crate of several kinds.** `chips/lmk05318` serves the front-end boards'
  bring-ups (`sdr-frontend`) and PE_SYNC, its bus code included (`lmk05318::driver`,
  2026-10-20: the 16-bit register pointer and four-byte identity read, which both had a copy
  of). Its sim model is `chips/lmk05318/sim` (`lmk05318-sim`, 2026-10-21), joined from
  `sdr-frontend-sim`'s and `pe-sync-sim`'s, which rested on the same evidence; each sim keeps
  its own I2C seam and calls the shared `transfer`. The APLLs' lock timing (`Lock`, per
  `Apll`) is the model's too, healthy by default; `pe-sync-sim` drives it for its slow and
  absent lock parity.

Two front-end board models stay in `lsdr-sim`: fe1005000, and fe4ch4007200 on the I2C core 1
only that sim answers.

## LMS7002M control code

`lms7002m` ports libusdr's `hw/lms7002m/lms7002m.c`: `Create`, and the `Lms7002m` cached state
whose operations return write `Batch`es.

libusdr's `device/m2_lm7_1/lms7002m_ctrl.c` is LMS7002M control code too, despite its
directory (the LimeSDR's `limesdr_ctrl.c` calls its `lms7002m_streaming_up`). Its functions
belong in `lms7002m` once a second driver needs them; until then a port of one may sit in its
first driver.

- **Moved** to `lms7002m::ctrl` (2026-10-13): those both LMS7 drivers call
  (`lms7002m_samplerate`, `_set_gain`, `_bb_set_badwidth`, `_fe_set_freq`, `_streaming_up`),
  and the paths and NCOs (`_rfe_set_path`, `_tfe_set_path`, `_fe_set_lna`, `_bb_set_freq`),
  which only the XSDR offers so far but which live on the same state.
- **Still in `xsdr`:** `lms7002m_streaming_down` (`portable/close.rs`, `streaming_down`),
  which its `Close` and its RX stream's destroy both build.

`Control` is `lms7002_dev_t`, each operation a sans-I/O `Operation`, and what libusdr's
callbacks ask of the board (antenna switches, `LimeLight` sample order) its `Frontend`. Board
composition stays in drivers.

## Extractions

| Crate | Date | Trigger | What moved |
|-------|------|---------|------------|
| `sdr-frontend` (+ `sdr-frontend-sim`) | 2026-10-13; bring-ups 2026-10-18; `fe4ch4007200` 2026-10-21 | the uSDR, XSDR and LSDr drivers, whose libusdr probes their connector | libusdr's front-end probe (`device/device_fe.c`), every board's identification, and the bring-ups and controls the probe's drivers run (`pciefe`, `xmass`, `supersync`, `simplesync`, `exm2pe`, `fe1005000`, `fe4ch4007200`). `Connector::probe` brings the board up whole and hands the driver the `FrontEnd` libusdr keeps (`struct dev_fe`); the driver keeps it, offers the controls its libusdr device offers, and re-exports the crate's types. The board models are shared by `usdr-sim` and `xsdr-sim` |
| `sdr-stream` (+ `sdr-stream-sim`) | 2026-10-18; TX 2026-10-19; extended TX cache 2026-10-21 | the XSDR's RX streams, then its TX streams, then its extended TX front end | from `usdr` (re-exported where its board and `NativeUsb` found them): the stream engine's registers and burst arithmetic; the original TX core's announcement words, status decoding and create checks (re-exported by `usdr`'s `fpga/tx_stream.rs`); the extended TX core's announcement cache. Sim: the RX engine, sync unit and TX core model with its transport buffers (re-exported by `usdr-sim`) |
| `sdr-cal` | 2026-10-19 | the XSDR's TX quality check needed the fit | `usdr`'s `cal::{fit, search}` (re-exported there); the fit uses the search, so both moved |
| `sdr-gearbox` | 2026-10-21 | the XSDR's DUC/DDC gateware | `usdr`'s `portable/fir_tables.rs`; the LSDr's sample rate loads the tables too, with five decimation tables only it uses (×3, ×5, ×6, ×64, ×128) |
| `sdr-formats` | 2026-10-21 | the XSDR's streams took its other formats, and the LimeSDR's stream setup selects a converter | `usdr`'s `dsp::{Converter, SampleFormat, ConversionError}` (re-exported there); a crate of its own rather than part of `sdr-stream`, whose engine the LimeSDR does not run (skeptic review, recorded in `sdr/xsdr/PORTING.md`) |
