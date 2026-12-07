//! A queue of chip operations run one after another, each built from the chip's cache only
//! when its turn comes: several `lms7002m_*` calls chained with libusdr's
//! `res = res ? res : ...`, so a failure ends the queue with the cache as libusdr leaves
//! it (later calls never built).

use bnb::u3;
use hal::{Sequence, SequenceAction, SequenceFailure};

use crate::batch::Batch;
use crate::chip::{
    DcDac, LmlConfig, LmlMap, Lms7002m, LpfParams, NoChannel, RbbMode, RbbPath, RxGainStage,
    RxMode, Synthesizer, TbbMode, TbbPath, Tsp, TspGenerator, TxGainStage, TxMode, TxPath,
};
use crate::regs::{Mac, RxPath};

/// The most calls one queue holds: `lms7002m_samplerate`'s tail with both channels running
/// in both directions.
const CAPACITY: usize = 32;

/// One chip operation, as libusdr's control and board code call it; run a list of them with
/// [`ChipCalls`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ChipCall {
    /// [`Lms7002m::mac_set`].
    MacSet(Mac),

    /// Pass the RX enable flags for A and B, followed by TX enable flags in the same order to [`Lms7002m::afe_enable`].
    AfeEnable([bool; 2], [bool; 2]),

    /// [`Lms7002m::tsp_enable`] with the target TSP and whether to enable it.
    TspEnable(Tsp, bool),

    /// Pass the processor and requested interpolation or decimation order to [`Lms7002m::tsp_int_dec`].
    TspIntDec(Tsp, u32),

    /// Pass the bypass flag and DC correction window code to [`Lms7002m::rxtsp_dc_corr`].
    RxtspDcCorr(bool, u3),

    /// [`Lms7002m::tsp_cmix`]. The signed tuning word expresses a fraction of the converter clock. Zero bypasses the mixer.
    TspCmix(Tsp, i32),

    /// [`Lms7002m::limelight_configure`].
    LimelightConfigure(LmlConfig),

    /// [`Lms7002m::limelight_switch_rx_mode`].
    LimelightSwitchRxMode(LmlConfig),

    /// Pass the SISO flags and lane maps, each ordered by port 1 then port 2 to [`Lms7002m::limelight_map`].
    LimelightMap([bool; 2], [LmlMap; 2]),

    /// [`Lms7002m::limelight_tsp_clock`]. The flag selects inverted transmit processor clocks.
    LimelightTspClock(LmlConfig, bool),

    /// [`Lms7002m::limelight_delays`].
    LimelightDelays(LmlConfig),

    /// [`Lms7002m::rfe_path`] with the selected path and its operating mode.
    RfePath(RxPath, RxMode),

    /// [`Lms7002m::trf_path`] with the selected path and its operating mode.
    TrfPath(TxPath, TxMode),

    /// [`Lms7002m::rfe_gain`]. The second operand is the requested gain in tenths of a decibel.
    RfeGain(RxGainStage, i32),

    /// [`Lms7002m::trf_gain`]. The second operand is the requested gain in tenths of a decibel.
    TrfGain(TxGainStage, i32),

    /// [`Lms7002m::rfe_gains`] (`lms7002m_rfe_gain` with `RFE_GAIN_NONE`).
    RfeGains,

    /// [`Lms7002m::rbb_path`] with the selected path and its operating mode.
    RbbPath(RbbPath, RbbMode),

    /// [`Lms7002m::rbb_lpf`].
    RbbLpf(LpfParams),

    /// Pass the requested receive PGA gain in tenths of a decibel to [`Lms7002m::rbb_pga`].
    RbbPga(i32),

    /// [`Lms7002m::tbb_path`] with the selected path and its operating mode.
    TbbPath(TbbPath, TbbMode),

    /// [`Lms7002m::tbb_lpf`].
    TbbLpf(LpfParams),

    /// Pass the signed correction added to the cached transmit gain code to [`Lms7002m::tbb_gain`].
    TbbGain(i8),

    /// [`Lms7002m::sxx_disable`].
    SxxDisable(Synthesizer),

    /// [`Lms7002m::dc_dac`]. The selected DAC takes the low eleven bits of the supplied code.
    DcDac(DcDac, i16),

    /// [`Lms7002m::tsp_gain_correction`]: I, then Q.
    TspGainCorrection(Tsp, u16, u16),

    /// [`Lms7002m::tsp_phase_correction`]. The selected TSP takes the low twelve bits of the correction code.
    TspPhaseCorrection(Tsp, i32),

    /// [`Lms7002m::tsp_generator`] with the target TSP, generator, and I and Q DC levels, in order.
    TspGenerator(Tsp, TspGenerator, i16, i16),
}

impl ChipCall {
    /// The call's writes, built from (and updating) `chip`'s cache.
    fn build(self, chip: &mut Lms7002m) -> Result<Batch, NoChannel> {
        Ok(match self {
            Self::MacSet(mac) => chip.mac_set(mac),
            Self::AfeEnable(rx, tx) => chip.afe_enable(rx, tx),
            Self::TspEnable(tsp, enable) => chip.tsp_enable(tsp, enable),
            Self::TspIntDec(tsp, order) => chip.tsp_int_dec(tsp, order)?,
            Self::RxtspDcCorr(bypass, window) => chip.rxtsp_dc_corr(bypass, window)?,
            Self::TspCmix(tsp, frequency) => chip.tsp_cmix(tsp, frequency)?,
            Self::LimelightConfigure(config) => chip.limelight_configure(config),
            Self::LimelightSwitchRxMode(config) => chip.limelight_switch_rx_mode(config),
            Self::LimelightMap(siso, maps) => chip.limelight_map(siso, maps),
            Self::LimelightTspClock(config, inverted) => chip.limelight_tsp_clock(config, inverted),
            Self::LimelightDelays(config) => chip.limelight_delays(config),
            Self::RfePath(path, mode) => chip.rfe_path(path, mode)?,
            Self::TrfPath(path, mode) => chip.trf_path(path, mode)?,
            Self::RfeGain(stage, gain) => chip.rfe_gain(stage, gain).0,
            Self::TrfGain(stage, gain) => chip.trf_gain(stage, gain)?.0,
            Self::RfeGains => chip.rfe_gains(),
            Self::RbbPath(path, mode) => chip.rbb_path(path, mode),
            Self::RbbLpf(params) => chip.rbb_lpf(params),
            Self::RbbPga(gain) => chip.rbb_pga(gain),
            Self::TbbPath(path, mode) => chip.tbb_path(path, mode),
            Self::TbbLpf(params) => chip.tbb_lpf(params),
            Self::TbbGain(gain) => chip.tbb_gain(gain),
            Self::SxxDisable(synthesizer) => chip.sxx_disable(synthesizer),
            Self::DcDac(dac, value) => chip.dc_dac(dac, value),
            Self::TspGainCorrection(tsp, i, q) => chip.tsp_gain_correction(tsp, i, q)?,
            Self::TspPhaseCorrection(tsp, correction) => chip.tsp_phase_correction(tsp, correction),
            Self::TspGenerator(tsp, generator, i, q) => chip.tsp_generator(tsp, generator, i, q),
        })
    }
}

/// The queue. Its owner keeps the chip and passes it to [`Calls::start`] and
/// [`Calls::complete`], so the calls see the cache as earlier ones left it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Calls {
    /// The calls; the first `len` are used.
    queue: [Option<ChipCall>; CAPACITY],

    /// How many it holds.
    len: usize,

    /// The next call to build.
    at: usize,

    /// The current call's writes.
    batch: Option<Batch>,

    /// A call found no bank selected (libusdr's `-EINVAL`), ending the queue.
    refused: bool,

    /// A write failed, ending the queue.
    failed: bool,
}

impl Calls {
    /// An empty queue.
    pub(crate) const fn new() -> Self {
        Self {
            queue: [None; CAPACITY],
            len: 0,
            at: 0,
            batch: None,
            refused: false,
            failed: false,
        }
    }

    /// Appends a call.
    ///
    /// # Panics
    ///
    /// Past the capacity: every queue the control code builds is bounded.
    pub(crate) fn push(&mut self, call: ChipCall) -> &mut Self {
        assert!(self.len < CAPACITY, "invariant: queues fit their capacity");
        self.queue[self.len] = Some(call);
        self.len += 1;
        self
    }

    /// Builds calls until one has a write pending or the queue ends; call it once the
    /// queue is complete, before [`Sequence`]-style use.
    pub(crate) fn start(&mut self, chip: &mut Lms7002m) {
        while !self.refused && self.batch.is_none_or(|batch| batch.next().is_none()) {
            let Some(call) = self.queue[..self.len].get(self.at).copied().flatten() else {
                self.batch = None;
                return;
            };
            self.at += 1;
            match call.build(chip) {
                Ok(batch) => self.batch = Some(batch),
                Err(NoChannel) => self.refused = true,
            }
        }
    }

    /// Whether a call found no bank selected.
    pub(crate) const fn refused(&self) -> bool {
        self.refused
    }

    /// The next action.
    pub(crate) fn next(&self) -> Option<SequenceAction> {
        if self.failed || self.refused {
            return None;
        }
        self.batch.as_ref().and_then(Sequence::next)
    }

    /// Applies the outcome of [`Self::next`]'s action, then builds what follows.
    pub(crate) fn complete<E>(
        &mut self,
        chip: &mut Lms7002m,
        result: Result<u32, E>,
    ) -> Result<(), SequenceFailure<E>> {
        if self.next().is_none() {
            return Ok(());
        }
        if let Some(batch) = &mut self.batch {
            batch.complete(result).inspect_err(|_| self.failed = true)?;
        }
        self.start(chip);
        Ok(())
    }
}

/// Chip operations run one after another on a chip's cache, each built only when its turn
/// comes, chained as libusdr's `res = res ? res : ...` chains them: a failed write ends the
/// run, and so does a banked call with no bank selected (libusdr's `-EINVAL`,
/// [`Self::refused`]). Boards compose their handlers from these (`lms7002m_mac_set`, then
/// the operation).
#[derive(Clone, Copy, Debug)]
pub struct ChipCalls {
    /// The chip's cache.
    chip: Lms7002m,

    /// The calls.
    calls: Calls,
}

impl ChipCalls {
    /// Starts `calls` on `chip`; `None` for more than 32 calls.
    #[must_use]
    pub fn new(mut chip: Lms7002m, calls: &[ChipCall]) -> Option<Self> {
        if calls.len() > CAPACITY {
            return None;
        }
        let mut queue = Calls::new();
        for &call in calls {
            queue.push(call);
        }
        queue.start(&mut chip);
        Some(Self { chip, calls: queue })
    }

    /// The chip's cache, as the calls have left it.
    #[must_use]
    pub const fn chip(&self) -> &Lms7002m {
        &self.chip
    }

    /// A call found no bank selected and ended the run before writing.
    #[must_use]
    pub const fn refused(&self) -> bool {
        self.calls.refused()
    }
}

impl Sequence for ChipCalls {
    fn next(&self) -> Option<SequenceAction> {
        self.calls.next()
    }

    fn complete<E>(&mut self, result: Result<u32, E>) -> Result<(), SequenceFailure<E>> {
        self.calls.complete(&mut self.chip, result)
    }
}
