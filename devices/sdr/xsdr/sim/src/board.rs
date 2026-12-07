//! The simulated board: FPGA register space plus the chips behind its SPI and I2C cores.
//!
//! Register and bus facts below cite the pinned libusdr (`device/m2_lm7_1/xsdr_ctrl.{c,h}`,
//! `device/generic_usdr/generic_regs.h`).

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use lms7002m_sim::{Lms7002m, Loopback};
use sdr_frontend_sim::{FrontEnd, Model};
use sdr_stream_sim::{RxEngine, SyncUnit, TxEngine, TxGrant, TxPacket};

use crate::chips::{Dac80501, I2cChip, Lp8758};
use crate::dc_estimator::DcEstimator;
use crate::trace::Op;
use crate::tx_phy::{MmcmFault, REG_CFG_PHY_1, TxPhy};

/// FPGA register holding the general-purpose outputs: `dev_gpo_set` writes
/// `(bank & 0x7f) << 24 | (data & 0xff)` (`M2PCI_REG_STAT_CTRL`, an 8-bit GPO core).
const REG_GPO: u32 = 0;
/// General-purpose input word 3, the hardware ID: `dev_gpi_get32` reads `16 + bank / 4`
/// with `IGPI_HWID` = 12.
const REG_GPI_HWID: u32 = 16 + 12 / 4;
/// General-purpose input word 0, the gateware's build stamp (`IGPI_USR_ACCESS2` = 0),
/// which libusdr's `/dm/revision` reads and its TX stream create checks.
const REG_GPI_USR_ACCESS2: u32 = 16;
/// The RX PHY's configuration port (`REG_CFG_PHY_0`, `generic_regs.h`). libusdr writes a
/// bank and address there (`xsdr_phy_rx_reg`) and reads back what it selected: on the
/// rate path, the `LimeLight` LFSR checkers' error counters (`xsdr_phy_lfsr_mimo_state`).
/// A sim choice: the link is error-free, so every read of the port returns 0, unless a test
/// scripts the reads ([`SimBoard::with_rx_phy_reads`]); a read after selecting the capture
/// bank returns a captured sample instead ([`RX_PHY_CAPTURE`]), and one after selecting a
/// DC-estimator word that word (`dc_estimator.rs`).
const REG_CFG_PHY_0: u32 = 56;
/// The RX PHY's capture bank (`PHY_REG_RXBANK_CAPTURE`): a read request's address selects
/// channel B with bit 7, the sample with bits 6:0 (`xsdr_phy_capture_get_item`), and the
/// next read of the port returns it, bits 11:0 I and 23:12 Q, 31:24 0 (not busy).
///
/// A sim choice, with no gateware source: the capture holds the TX PHY generator's
/// A/B-I/Q table as the digital and baseband loopbacks would bring it back, sample `n`
/// being the table's word `n` counted from the newest push (libusdr loads the table
/// "in reverse order", `xsdr_phy_load_sincos_64`). That makes libusdr's own 64-sample
/// tone fit its model (I a sine, Q a cosine, advancing), so its TX quality check passes
/// at once. The table is read whatever the loopbacks or generator do, with no noise.
const RX_PHY_CAPTURE: u32 = 5;
/// The newest-first index a reversed capture's sample 0 reads: the last of the table's 64
/// words, the oldest.
const REVERSED_FROM: usize = 63;

/// GPO bank `IGPO_LMS_PWR`: LMS7002M LDO enable, reset and RX/TX enables.
const GPO_LMS_PWR: u8 = 0;
/// `IGPO_LMS_PWR` bit 4 hands the second I2C bus to the FPGA's I2C core. Evidence:
/// `_xsdr_init_revo` sets it ("Take control of second I2C bus") before talking to the LMS
/// PMIC on bus 1 and clears it ("Switch second I2C to gpio control") afterwards.
const LMS_PWR_SECOND_I2C: u32 = 1 << 4;
/// GPO bank `IGPO_LMS8_CTRL` (sSDR only).
const GPO_LMS8_CTRL: u8 = 15;
/// `IGPO_LMS8_CTRL` bit 0 steers SPI bus 0 to the LMS8001. Evidence: `xsdr_trspi_lms8`
/// writes 0x81 before an LMS8001 transfer and 0x80 after it.
const LMS8_SPI_SELECT: u32 = 1;

/// SPI bus carrying the LMS7002M (`SPI_LMS7`), and on sSDR also the LMS8001.
const SPI_LMS: u32 = 0;
/// The LMS7002M's metal-mask revision. `lms7002m_create`, the only version check on this
/// family's path, ignores it; 0 is a sim choice.
const LMS7_MASK: u8 = 0;
/// The LMS7002M's reference clock, which its VCO comparator model needs: the internal
/// 26 MHz reference `_xsdr_init_revx` selects (`XSDR_INT_REFCLK` in `xsdr_ctrl.c`, the
/// `fref` libusdr tunes with). The model does not follow a later switch to an external
/// reference.
const LMS7_REFERENCE_HZ: u32 = 26_000_000;

/// The LP8758 every variant has (`I2C_BUS_LP8758_FPGA`: bus 0, `I2C_DEV_PMIC_FPGA` 0x60).
const I2C_FPGA_PMIC: I2cAddress = I2cAddress { bus: 0, addr: 0x60 };
/// HWID PHY bit 0x08: the extended TX front end (`PHY_EXTENDED_TXFE`).
const PHY_EXTENDED_TX: u32 = 0x08;
/// The XTRX's LMS7002M supply LP8758 (`I2C_BUS_LP8758_LMSINIT`: bus 1, 0x60).
const I2C_LMS_PMIC: I2cAddress = I2cAddress { bus: 1, addr: 0x60 };
/// The XTRX revision-5 DAC80501 (`I2C_BUS_DAC80501`: bus 0, `I2C_DEV_DAC80501M_A0_SCL`
/// 0x4b).
const I2C_DAC80501: I2cAddress = I2cAddress { bus: 0, addr: 0x4b };
/// The M.2 connector's I2C bus (`I2C_BUS_FRONTEND`, as on the uSDR), where an attached
/// front end's chips answer.
const FRONT_END_BUS: u8 = 1;

/// The family members libusdr tells apart by HWID bits 23:16 (`enum xsdr_devices`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    /// XSDR (`XSDR_DEV` 0x30): libusdr's `new_rev` path with one PMIC and a front-end probe.
    Xsdr,

    /// XTRX (`XTRX_DEV` 0x2e): the older `revo` path with a second, LMS-side PMIC and a
    /// reference-trim DAC. Modelled as revision 5 (DAC80501 fitted).
    Xtrx,

    /// sSDR (`SSDR_DEV` 0x31). Identified only: the sim has no LMS8001.
    Ssdr,

    /// sSDR Pro (`SSDRPRO_DEV` 0x33). Identified only: the sim has no LMS8001.
    SsdrPro,
}

impl Variant {
    /// The device ID libusdr reads from HWID bits 23:16.
    #[must_use]
    pub const fn device_id(self) -> u8 {
        match self {
            Self::Xsdr => 0x30,
            Self::Xtrx => 0x2e,
            Self::Ssdr => 0x31,
            Self::SsdrPro => 0x33,
        }
    }

    /// The FPGA-side PMIC's revision word. libusdr expects 0xe302 on sSDR Pro and 0xe001
    /// on the others (`_xsdr_init_revx`, `_xsdr_init_revo`).
    const fn fpga_pmic_revision(self) -> u16 {
        match self {
            Self::SsdrPro => 0xe302,
            Self::Xsdr | Self::Xtrx | Self::Ssdr => 0xe001,
        }
    }
}

/// An I2C device address: FPGA I2C bus number and 7-bit device address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct I2cAddress {
    /// The FPGA I2C bus the device sits on.
    pub bus: u8,

    /// The 7-bit device address.
    pub addr: u16,
}

impl I2cAddress {
    /// Decodes libusdr's `ls_op` I2C address (`MAKE_LSOP_I2C_ADDR`):
    /// `[31:24] instance, [23:16] bus, [15:0] device`. The board has one I2C core, so the
    /// instance is ignored.
    #[must_use]
    pub fn from_lsop(lsop: u32) -> Self {
        let [_instance, bus, hi, lo] = lsop.to_be_bytes();
        Self {
            bus,
            addr: u16::from_be_bytes([hi, lo]),
        }
    }
}

impl fmt::Display for I2cAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{:#04x}", self.bus, self.addr)
    }
}

/// A transfer the board cannot complete.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SimError {
    /// No SPI device is wired to this bus.
    #[error("no SPI device on bus {0}")]
    NoSpiDevice(u32),
}

/// A healthy LMS7 family board whose chips answer as the pinned libusdr expects.
#[derive(Debug)]
pub struct SimBoard {
    /// FPGA registers, by address; unwritten registers read zero.
    regs: BTreeMap<u32, u32>,

    /// Last data written to each general-purpose output bank.
    gpo: BTreeMap<u8, u32>,

    /// The RF transceiver on SPI bus 0.
    lms: Lms7002m,

    /// The FPGA-side LP8758 on bus 0.
    fpga_pmic: Lp8758,

    /// The XTRX's LMS-side LP8758 on bus 1.
    lms_pmic: Option<Lp8758>,

    /// The XTRX's reference-trim DAC.
    dac: Option<Dac80501>,

    /// The front end on the M.2 connector, if any; see [`SimBoard::with_front_end`].
    front_end: Option<Model>,

    /// Values the RX PHY port returns, in order, before [`Self::rx_phy_after`].
    rx_phy_script: VecDeque<u32>,

    /// What the RX PHY port returns once the script is spent.
    rx_phy_after: u32,

    /// The RX PHY port's last write.
    rx_phy_request: u32,

    /// The capture reads the generator's table oldest first ([`SimBoard::with_reversed_capture`]).
    capture_reversed: bool,

    /// The RX PHY's DC estimator (`dc_estimator.rs`).
    dc_estimator: DcEstimator,

    /// The RX stream engine (`sdr-stream-sim`'s, the uSDR sim's model): the same
    /// `ipblks/streams` cores at the same registers (`m2_lm7_1.c`'s `/ll/srx/0`,
    /// `/ll/rfe/0` and `/ll/sync/0` match `m2_lm6_1.c`'s), so the same assumptions hold,
    /// channel B on lanes 2 and 3 as libusdr's `sfe_rx4_configure` puts it.
    rx: RxEngine,

    /// The TX stream core and its transport buffers (`sdr-stream-sim`'s, the uSDR sim's
    /// model): the original core at the same registers (`m2_lm7_1.c` passes
    /// `M2PCI_REG_WR_TXDMA_CNF_L`, `M2PCI_REG_WR_SYNC_CTRL` and `M2PCI_REG_RD_TXDMA_STAT`,
    /// as `m2_lm6_1.c` does), or with HWID PHY bit 0x08 the extended one at
    /// `M2PCI_REG_WR_TXDMA_CFG0` and `CSR_TFE4_BASE` ([`SimBoard::with_hwid`]).
    tx: TxEngine,

    /// The TX PHY port and its MMCM (`tx_phy.rs`).
    tx_phy: TxPhy,

    /// The stream sync unit, which releases the RX engine's blocks and the TX core's
    /// packets.
    sync: SyncUnit,

    /// Virtual time, advanced only by [`SimBoard::sleep_us`].
    now_us: u64,

    /// Every operation performed, in order.
    trace: Vec<Op>,
}

impl SimBoard {
    /// A board of the given variant.
    ///
    /// Its HWID is `device_id << 16`. Assumption: gateware revision (bits 15:8) and PHY
    /// feature bits (7:0) are 0, since the real values are not in the source. `xsdr_init`
    /// only stores the PHY bits, and the revision matters only to sSDR's LMS8001 stepping,
    /// so neither changes the XSDR/XTRX init trace; [`SimBoard::with_hwid`] overrides both.
    #[must_use]
    pub fn new(variant: Variant) -> Self {
        let xtrx = variant == Variant::Xtrx;
        Self {
            regs: BTreeMap::from([(REG_GPI_HWID, u32::from(variant.device_id()) << 16)]),
            gpo: BTreeMap::new(),
            lms: Lms7002m::new(LMS7_MASK).with_reference(LMS7_REFERENCE_HZ),
            fpga_pmic: Lp8758::with_revision(variant.fpga_pmic_revision()),
            // The C requires 0xe001 here too (`_xsdr_init_revo`).
            lms_pmic: xtrx.then(|| Lp8758::with_revision(0xe001)),
            dac: xtrx.then(Dac80501::new),
            front_end: None,
            rx_phy_script: VecDeque::new(),
            rx_phy_after: 0,
            rx_phy_request: 0,
            capture_reversed: false,
            dc_estimator: DcEstimator::default(),
            rx: RxEngine::default(),
            tx: TxEngine::default(),
            tx_phy: TxPhy::default(),
            sync: SyncUnit::default(),
            now_us: 0,
            trace: Vec::new(),
        }
    }

    /// The same board whose RX PHY port returns `script`, one value per read, then `after`
    /// on every read: LFSR error counts for the rate path's link calibration (four
    /// counters per check, a check ending at the first with errors).
    #[must_use]
    pub fn with_rx_phy_reads(mut self, script: impl IntoIterator<Item = u32>, after: u32) -> Self {
        self.rx_phy_script = script.into_iter().collect();
        self.rx_phy_after = after;
        self
    }

    /// The same board whose RX PHY capture reads the TX generator's table oldest first:
    /// libusdr's tone comes back running backwards, which its quality check's fit never
    /// matches (fault injection, not a model).
    #[must_use]
    pub fn with_reversed_capture(mut self) -> Self {
        self.capture_reversed = true;
        self
    }

    /// The same board with its LMS7002M's VCO comparators reading "fail" at cap code `cap`
    /// (`lms7002m-sim`'s fault injection), to drive libusdr's tuning error paths.
    #[must_use]
    pub fn with_lms_comparator_failure(mut self, cap: u8) -> Self {
        self.lms = self.lms.with_comparator_failure(cap);
        self
    }

    /// The same board with an RF loop from its LMS7002M's transmitter to its receiver
    /// (`lms7002m-sim`'s model), which the RX PHY's DC estimator measures; without one, as
    /// by default, the estimator reads a silent receiver.
    #[must_use]
    pub fn with_loopback(mut self, loopback: Loopback) -> Self {
        self.lms = self.lms.with_loopback(loopback);
        self
    }

    /// The same board reporting `hwid` instead, for gateware the model does not name.
    /// PHY bit 0x08 (`PHY_EXTENDED_TXFE`) gives it the extended TX core
    /// (`CORE_EXFETX_DMA32_R0_2`, `sdr-stream-sim`'s model, the uSDR sim's).
    #[must_use]
    pub fn with_hwid(mut self, hwid: u32) -> Self {
        self.regs.insert(REG_GPI_HWID, hwid);
        self.tx = if hwid & PHY_EXTENDED_TX != 0 {
            TxEngine::extended()
        } else {
            TxEngine::default()
        };
        self
    }

    /// The same board whose gateware is stamped `build` (`USR_ACCESS2`, read 0 by
    /// default). libusdr's TX stream create refuses gateware built before
    /// `MINIM_FWID_COMPAT` (0xD2B10C09), which 0 is.
    #[must_use]
    pub fn with_gateware_build(mut self, build: u32) -> Self {
        self.regs.insert(REG_GPI_USR_ACCESS2, build);
        self
    }

    /// The same board with `front_end` on its M.2 connector, modelled as on the uSDR's
    /// sim (`sdr-frontend-sim`). Without one, as by default, the connector's bus is idle.
    #[must_use]
    pub fn with_front_end(mut self, front_end: FrontEnd) -> Self {
        self.front_end = Some(Model::new(front_end));
        self
    }

    /// The same board whose front end's LMK05318 (`SimpleSync`, XMASS) reports its charge
    /// pumps out of range forever, so its APLLs never lock.
    ///
    /// # Panics
    ///
    /// If no front end with an LMK05318 is attached.
    #[must_use]
    pub fn with_unlocked_front_end_clock(mut self) -> Self {
        let unlocked = self.front_end.as_mut().is_some_and(Model::unlock_lmk05318);
        assert!(unlocked, "no front end with an LMK05318 is attached");
        self
    }

    /// The same board whose front end's LMK05318 (`SimpleSync`, XMASS) does not answer: its
    /// reads return the idle bus, as for an absent chip.
    ///
    /// # Panics
    ///
    /// If no front end with an LMK05318 is attached.
    #[must_use]
    pub fn without_front_end_clock(mut self) -> Self {
        let removed = self.front_end.as_mut().is_some_and(Model::remove_lmk05318);
        assert!(removed, "no front end with an LMK05318 is attached");
        self
    }

    /// The same XTRX without its DAC80501: a revision 4 board, whose MCP4725 at 0x62 is
    /// not modelled, so both DACs' addresses read the idle bus (libusdr takes the DAC80501
    /// ID 0xFFFF for revision 4).
    #[must_use]
    pub fn without_trim_dac(mut self) -> Self {
        self.dac = None;
        self
    }

    /// The XTRX DAC80501's output code (register 8), if one is fitted.
    #[must_use]
    pub fn trim_dac_code(&self) -> Option<u16> {
        self.dac.as_ref().map(Dac80501::code)
    }

    /// The same board with an FPGA-side PMIC reporting `revision` (`OTP_REV << 8 |
    /// DEV_REV`) instead of the one libusdr expects, to exercise its refusal.
    #[must_use]
    pub fn with_fpga_pmic_revision(mut self, revision: u16) -> Self {
        self.fpga_pmic = Lp8758::with_revision(revision);
        self
    }

    /// Writes a 32-bit FPGA register.
    pub fn write_reg(&mut self, addr: u32, value: u32) {
        self.trace.push(Op::RegWrite { addr, value });
        self.rx.on_write(addr, value);
        self.tx.on_write(addr, value);
        self.sync.on_write(addr, value);
        if addr == REG_CFG_PHY_1 {
            self.tx_phy.on_write(value);
        }
        if addr == REG_CFG_PHY_0 {
            self.rx_phy_request = value;
            self.dc_estimator.on_write(value, self.now_us);
        }
        self.play_tx();
        if addr == REG_GPO {
            let [bank, ..] = value.to_be_bytes();
            self.gpo.insert(bank & 0x7f, value & 0xff);
        }
        self.regs.insert(addr, value);
    }

    /// Reads a 32-bit FPGA register.
    pub fn read_reg(&mut self, addr: u32) -> u32 {
        let value = match addr {
            REG_CFG_PHY_0 => self.rx_phy_read(),
            REG_CFG_PHY_1 => self.tx_phy.status(),
            _ => self
                .tx
                .status_word(addr)
                .or_else(|| self.regs.get(&addr).copied())
                .unwrap_or(0),
        };
        self.trace.push(Op::RegRead { addr, value });
        value
    }

    /// A read of the RX PHY port: a captured sample after a capture read request, else the
    /// script's next value or what follows it.
    fn rx_phy_read(&mut self) -> u32 {
        if let Some(word) = self.dc_estimator.read(self.now_us, &self.lms) {
            return word;
        }
        let request = self.rx_phy_request;
        let capture_read = request >> 31 == 0 && (request >> 24 & 0x7f) == RX_PHY_CAPTURE;
        if capture_read {
            let address = request >> 16 & 0xff;
            let mut index = usize::try_from(address & 0x7f).expect("7 bits");
            if self.capture_reversed {
                index = REVERSED_FROM - index % (REVERSED_FROM + 1);
            }
            return self.tx_phy.table_word(address & 0x80 != 0, index) & 0x00ff_ffff;
        }
        self.rx_phy_script.pop_front().unwrap_or(self.rx_phy_after)
    }

    /// The next RX block the stream engine delivers, with its two out-of-band words, or
    /// `None` while the engine is stopped or the sync unit holds it. Below the register
    /// seam libusdr and `xsdr` share, so not traced.
    pub fn rx_next_block(&mut self) -> Option<(Vec<u8>, [u64; 2])> {
        let released = self.sync.releases(self.rx.running(), self.tx.running());
        self.rx.next_block(released)
    }

    /// Sets the TX buffers up as the `PCIe` driver does: 32 of `block_bytes`, free, none
    /// with a completion record. Below the register seam, so not traced.
    pub fn tx_open(&mut self, block_bytes: usize) {
        self.tx.open(block_bytes);
    }

    /// Bytes in each TX buffer.
    #[must_use]
    pub fn tx_block_bytes(&self) -> usize {
        self.tx.block_bytes()
    }

    /// Hands out the next free TX buffer, with its completion record (the TX core's first
    /// three status words and the kernel time) if a played packet freed it; `None` while
    /// every buffer holds a packet not yet played. Not traced.
    pub fn tx_grant(&mut self) -> Option<TxGrant> {
        self.tx.grant()
    }

    /// The host's bytes for the buffer it was last granted, which the next announcement
    /// at registers 12 and 13 hands to the core. Not traced.
    pub fn tx_load(&mut self, bytes: &[u8]) {
        self.tx.load(bytes);
    }

    /// Releases the TX buffers. Not traced.
    pub fn tx_close(&mut self) {
        self.tx.close();
    }

    /// The packets the TX core has played, in order.
    #[must_use]
    pub fn tx_packets(&self) -> &[TxPacket] {
        self.tx.played()
    }

    /// Sets the TX core's four status words (registers 28 to 31), which later completion
    /// records also carry.
    pub fn set_tx_status(&mut self, words: [u32; 4]) {
        self.tx.set_status(words);
    }

    /// Injects `fault` into the TX MMCM's model from now on (fault injection, not a
    /// model; see [`MmcmFault`]).
    pub fn set_tx_mmcm_fault(&mut self, fault: MmcmFault) {
        self.tx_phy.set_fault(fault);
    }

    /// The same board with `fault` injected into its TX MMCM.
    #[must_use]
    pub fn with_tx_mmcm_fault(mut self, fault: MmcmFault) -> Self {
        self.set_tx_mmcm_fault(fault);
        self
    }

    /// An MMCM register behind the TX PHY port's DRP.
    #[must_use]
    pub fn tx_mmcm_reg(&self, addr: u8) -> u16 {
        self.tx_phy.mmcm_reg(addr)
    }

    /// Plays the TX core's announced packets if it runs and the sync unit lets it.
    fn play_tx(&mut self) {
        let released = self.sync.releases(self.rx.running(), self.tx.running());
        // The kernel's nanosecond clock, low 32 bits, as the `PCIe` driver records it.
        let kernel_time =
            u32::try_from(self.now_us.wrapping_mul(1000) & 0xffff_ffff).expect("32 bits");
        self.tx.play(released, kernel_time);
    }

    /// Shifts one 32-bit word through the SPI device on `bus` and returns the word read back.
    ///
    /// While `IGPO_LMS8_CTRL` selects the LMS8001, the transfer goes to it instead of the
    /// LMS7002M. No variant the sim models fits one, so, as a sim choice, the floating MISO
    /// reads all ones.
    ///
    /// # Errors
    ///
    /// [`SimError::NoSpiDevice`] when nothing is wired to `bus`.
    pub fn spi(&mut self, bus: u32, out: u32) -> Result<u32, SimError> {
        if bus != SPI_LMS {
            return Err(SimError::NoSpiDevice(bus));
        }
        let lms8_selected = self.gpo(GPO_LMS8_CTRL).unwrap_or(0) & LMS8_SPI_SELECT != 0;
        let read = if lms8_selected {
            u32::MAX
        } else {
            self.lms.transact(out)
        };
        self.trace.push(Op::Spi { bus, out, read });
        Ok(read)
    }

    /// Writes `write` to the device at `addr`, then reads `read_len` bytes in wire order.
    ///
    /// Neither libusdr transport reports a missing acknowledge, so an absent device is not
    /// an error: as a sim choice (the same as `usdr-sim`'s), its reads return the
    /// idle-high bus, `0xff` per byte. libusdr's front-end probe relies on that to find no
    /// front end on XSDR's bus 1 unless one is attached ([`SimBoard::with_front_end`]).
    pub fn i2c(&mut self, addr: I2cAddress, write: &[u8], read_len: usize) -> Vec<u8> {
        let second_bus_to_fpga = self.gpo(GPO_LMS_PWR).unwrap_or(0) & LMS_PWR_SECOND_I2C != 0;
        let chip: Option<&mut dyn I2cChip> = match addr {
            I2C_FPGA_PMIC => Some(&mut self.fpga_pmic),
            I2C_LMS_PMIC if second_bus_to_fpga => {
                self.lms_pmic.as_mut().map(|c| c as &mut dyn I2cChip)
            }
            I2C_DAC80501 => self.dac.as_mut().map(|c| c as &mut dyn I2cChip),
            I2cAddress {
                bus: FRONT_END_BUS,
                addr,
            } => self
                .front_end
                .as_mut()
                .and_then(|front_end| front_end.chip(addr)),
            _ => None,
        };
        let read = chip.map_or_else(
            || vec![0xff; read_len],
            |chip| chip.transfer(write, read_len),
        );
        self.trace.push(Op::I2c {
            addr,
            write: write.to_vec(),
            read: read.clone(),
        });
        read
    }

    /// Advances virtual time.
    pub fn sleep_us(&mut self, us: u64) {
        self.now_us += us;
        self.trace.push(Op::Sleep { us });
    }

    /// Virtual microseconds elapsed since the board was created.
    #[must_use]
    pub fn now_us(&self) -> u64 {
        self.now_us
    }

    /// Every operation performed so far, in order.
    #[must_use]
    pub fn trace(&self) -> &[Op] {
        &self.trace
    }

    /// The last data written to a general-purpose output bank, if any.
    #[must_use]
    pub fn gpo(&self, bank: u8) -> Option<u32> {
        self.gpo.get(&bank).copied()
    }

    /// An LMS7002M register.
    #[must_use]
    pub fn lms7_reg(&self, addr: u16) -> u16 {
        self.lms.reg(addr)
    }

    /// A register of the front end's clock synchronizer, if a front end with one is
    /// attached.
    #[must_use]
    pub fn front_end_clock_reg(&self, addr: u16) -> Option<u8> {
        self.front_end
            .as_ref()
            .and_then(|front_end| front_end.clock_reg(addr))
    }

    /// The front end's oscillator DAC code, if a front end with one is attached.
    #[must_use]
    pub fn front_end_dac_code(&self) -> Option<u16> {
        self.front_end.as_ref().and_then(Model::dac_code)
    }

    /// A register of the FPGA-side LP8758.
    #[must_use]
    pub fn fpga_pmic_reg(&self, addr: u8) -> u8 {
        self.fpga_pmic.reg(addr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hwid_carries_the_device_id_libusdr_dispatches_on() {
        let mut board = SimBoard::new(Variant::Xtrx);
        assert_eq!((board.read_reg(REG_GPI_HWID) >> 16) & 0xff, 0x2e);
    }

    #[test]
    fn gpo_writes_latch_per_bank() {
        let mut board = SimBoard::new(Variant::Xsdr);
        board.write_reg(REG_GPO, 17 << 24 | 1);
        board.write_reg(REG_GPO, 9);
        assert_eq!(board.gpo(17), Some(1));
        assert_eq!(board.gpo(GPO_LMS_PWR), Some(9));
    }

    #[test]
    fn the_xtrx_lms_pmic_answers_only_while_the_fpga_owns_bus_1() {
        let mut board = SimBoard::new(Variant::Xtrx);
        assert_eq!(board.i2c(I2C_LMS_PMIC, &[0x00], 1), vec![0xff]);
        board.write_reg(REG_GPO, LMS_PWR_SECOND_I2C);
        assert_eq!(board.i2c(I2C_LMS_PMIC, &[0x00], 1), vec![0x01]);
    }

    #[test]
    fn xsdr_has_nothing_on_bus_1() {
        let mut board = SimBoard::new(Variant::Xsdr);
        board.write_reg(REG_GPO, LMS_PWR_SECOND_I2C);
        assert_eq!(board.i2c(I2C_LMS_PMIC, &[0x00], 1), vec![0xff]);
    }

    #[test]
    fn selecting_the_lms8001_hides_the_lms7002m() {
        let mut board = SimBoard::new(Variant::Ssdr);
        board.write_reg(REG_GPO, u32::from(GPO_LMS8_CTRL) << 24 | 0x81);
        assert_eq!(board.spi(SPI_LMS, 0x002f_0000), Ok(u32::MAX));
        board.write_reg(REG_GPO, u32::from(GPO_LMS8_CTRL) << 24 | 0x80);
        assert_ne!(board.spi(SPI_LMS, 0x002f_0000), Ok(u32::MAX));
    }

    #[test]
    fn the_rx_phy_port_reads_an_error_free_link() {
        let mut board = SimBoard::new(Variant::Xsdr);
        board.write_reg(REG_CFG_PHY_0, 0x0308_0000);
        assert_eq!(board.read_reg(REG_CFG_PHY_0), 0, "no LFSR errors counted");
    }

    #[test]
    fn scripted_rx_phy_reads_come_in_order_then_repeat_the_last_value() {
        let mut board = SimBoard::new(Variant::Xsdr).with_rx_phy_reads([3, 0], 7);
        let reads: Vec<u32> = (0..4).map(|_| board.read_reg(REG_CFG_PHY_0)).collect();
        assert_eq!(reads, [3, 0, 7, 7]);
    }

    #[test]
    fn a_started_tx_core_plays_an_announced_packet_and_the_tx_port_reports_lock() {
        let mut board = SimBoard::new(Variant::Xsdr).with_gateware_build(0xd2b1_0c09);
        assert_eq!(board.read_reg(REG_GPI_USR_ACCESS2), 0xd2b1_0c09);
        board.tx_open(64);
        // `sfe_tx4_ctl`'s start, then free-running sync, then one sample "now".
        board.write_reg(14, 3);
        board.write_reg(14, 1 << 31 | 7 << 16);
        assert!(board.tx_grant().is_some());
        board.tx_load(&[1, 0, 2, 0]);
        board.write_reg(12, 1 << 30);
        board.write_reg(13, u32::MAX);
        assert_eq!(board.tx_packets().len(), 1, "played at once");
        board.write_reg(REG_CFG_PHY_1, 2 << 24 | 4);
        assert_eq!(board.read_reg(REG_CFG_PHY_1) & 1 << 8, 1 << 8, "locked");
    }

    #[test]
    fn unwired_spi_buses_are_errors() {
        let mut board = SimBoard::new(Variant::Xsdr);
        assert_eq!(board.spi(1, 0), Err(SimError::NoSpiDevice(1)));
    }

    #[test]
    fn every_operation_is_traced_in_order() {
        let mut board = SimBoard::new(Variant::Xsdr);
        board.write_reg(REG_GPO, 0);
        board.sleep_us(5);
        board.i2c(I2C_FPGA_PMIC, &[0x00], 1);
        assert_eq!(board.trace().len(), 3);
        assert_eq!(board.trace()[1], Op::Sleep { us: 5 });
        assert_eq!(board.now_us(), 5);
    }
}
