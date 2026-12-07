//! RX gain control: the gain policy a caller asks for, and the bookkeeping
//! that keeps a manual gain in force across retunes.
//!
//! libbladeRF exposes the RX gain as one overall value in dB, but the RFIC
//! stores an index into a gain table. On the bladeRF 2.0 the dB-to-index
//! offset differs per band (it changes at 1.3 GHz and 4 GHz), so after a
//! retune across a band edge the same index means a different dB value.
//! [`RxGainState`] remembers the manual gain the caller asked for and writes
//! it again after every retune of that channel, so the dB value holds.

use std::cell::Cell;

use bladerf_sys::*;

use crate::{BladeRFChannel, BladeRFGainMode, BladeRfError};

/// How an RX channel's gain is controlled.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum BladeRFRxGain {
    /// The RFIC's automatic gain control, with the given loop.
    Agc(BladeRFAgc),

    /// Manual gain: the overall system gain in dB. libbladeRF clamps it into
    /// the range valid at the current frequency (see
    /// [`BladeRF::get_gain_range`](crate::BladeRF::get_gain_range)).
    Manual(i32),
}

/// The automatic gain control loops the RFIC offers.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum BladeRFAgc {
    /// The device's default AGC loop.
    Default,

    /// Fast attack: reacts to bursts within the packet.
    FastAttack,

    /// Slow attack: for continuous signals.
    SlowAttack,

    /// Hybrid of the slow and fast loops.
    Hybrid,
}

impl From<BladeRFAgc> for BladeRFGainMode {
    fn from(agc: BladeRFAgc) -> Self {
        match agc {
            BladeRFAgc::Default => Self::Default,
            BladeRFAgc::FastAttack => Self::FastAttackAgc,
            BladeRFAgc::SlowAttack => Self::SlowAttackAgc,
            BladeRFAgc::Hybrid => Self::HybridAgc,
        }
    }
}

/// The driver calls the gain bookkeeping makes. `BladeRF` implements these
/// over libbladeRF; tests use a recording fake.
pub(crate) trait GainDriver {
    fn driver_gain_mode(
        &self,
        channel: bladerf_channel,
        mode: BladeRFGainMode,
    ) -> Result<(), BladeRfError>;
    fn driver_gain(&self, channel: bladerf_channel, gain_db: i32) -> Result<(), BladeRfError>;
}

/// Number of RX channels a bladeRF can have (the 2.0 has two).
const RX_CHANNELS: usize = 2;

/// The manual gain in force on each RX channel, `None` while it runs AGC
/// (or before anything was set).
#[derive(Debug, Default)]
pub(crate) struct RxGainState {
    /// Last requested manual gain in dB per RX channel, cleared when AGC takes over.
    manual_db: [Cell<Option<i32>>; RX_CHANNELS],
}

/// The slot an RX channel's state lives in; `None` for TX and out-of-range
/// channels. libbladeRF numbers channels `(index << 1) | is_tx`.
fn rx_slot(channel: bladerf_channel) -> Option<usize> {
    let is_tx = channel & 1 == 1;
    let index = usize::try_from(channel >> 1).ok()?;
    (!is_tx && index < RX_CHANNELS).then_some(index)
}

impl RxGainState {
    /// Put `channel` under `gain`.
    ///
    /// A manual gain selects MGC before writing the value: the AD9361 drops
    /// a gain write made under AGC. (`bladerf_set_gain` would switch modes
    /// on its own, but with a logged warning.)
    pub(crate) fn apply(
        &self,
        driver: &impl GainDriver,
        channel: BladeRFChannel,
        gain: BladeRFRxGain,
    ) -> Result<(), BladeRfError> {
        let raw = channel as bladerf_channel;
        let slot = rx_slot(raw).ok_or(BladeRfError::Inval)?;
        match gain {
            BladeRFRxGain::Manual(gain_db) => {
                driver.driver_gain_mode(raw, BladeRFGainMode::Mgc)?;
                driver.driver_gain(raw, gain_db)?;
                self.manual_db[slot].set(Some(gain_db));
            }
            BladeRFRxGain::Agc(agc) => {
                driver.driver_gain_mode(raw, agc.into())?;
                self.manual_db[slot].set(None);
            }
        }
        Ok(())
    }

    /// Write `channel`'s manual gain again, if it has one. Call this after
    /// tuning the channel: the RFIC holds a gain-table index, and the dB
    /// value that index stands for changes with the band.
    pub(crate) fn reapply(
        &self,
        driver: &impl GainDriver,
        channel: bladerf_channel,
    ) -> Result<(), BladeRfError> {
        match rx_slot(channel).and_then(|slot| self.manual_db[slot].get()) {
            Some(gain_db) => driver.driver_gain(channel, gain_db),
            None => Ok(()),
        }
    }

    /// Record a gain written through the raw `set_gain`. On RX that call
    /// switches the channel to MGC, so the value is now the manual gain.
    pub(crate) fn record_gain(&self, channel: bladerf_channel, gain_db: i32) {
        if let Some(slot) = rx_slot(channel) {
            self.manual_db[slot].set(Some(gain_db));
        }
    }

    /// Record a mode set through the raw `set_gain_mode`. Any AGC mode ends
    /// the manual gain; MGC keeps whatever gain the RFIC already holds.
    pub(crate) fn record_mode(&self, channel: bladerf_channel, mode: BladeRFGainMode) {
        if let Some(slot) = rx_slot(channel) {
            if mode != BladeRFGainMode::Mgc {
                self.manual_db[slot].set(None);
            }
        }
    }

    /// The manual gain in force on `channel`, if any.
    pub(crate) fn manual_gain(&self, channel: BladeRFChannel) -> Option<i32> {
        rx_slot(channel as bladerf_channel).and_then(|slot| self.manual_db[slot].get())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Gain-setting operation recorded by the test driver.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Call {
        /// Channel and gain-control mode requested.
        Mode(bladerf_channel, BladeRFGainMode),

        /// Channel and overall gain requested in dB.
        Gain(bladerf_channel, i32),
    }

    /// Test driver that captures the order of gain changes.
    #[derive(Default)]
    struct Recorder {
        /// Gain operations in invocation order, including rejected writes.
        calls: RefCell<Vec<Call>>,

        /// Makes gain writes return a range error.
        reject_gain: bool,
    }

    impl GainDriver for Recorder {
        fn driver_gain_mode(
            &self,
            channel: bladerf_channel,
            mode: BladeRFGainMode,
        ) -> Result<(), BladeRfError> {
            self.calls.borrow_mut().push(Call::Mode(channel, mode));
            Ok(())
        }

        fn driver_gain(&self, channel: bladerf_channel, gain_db: i32) -> Result<(), BladeRfError> {
            self.calls.borrow_mut().push(Call::Gain(channel, gain_db));
            if self.reject_gain {
                return Err(BladeRfError::Range);
            }
            Ok(())
        }
    }

    const RX1: bladerf_channel = BladeRFChannel::Rx1 as bladerf_channel;
    const RX2: bladerf_channel = BladeRFChannel::Rx2 as bladerf_channel;
    const TX1: bladerf_channel = BladeRFChannel::Tx1 as bladerf_channel;

    #[test]
    fn rx_gain_manual_selects_mgc_before_writing_the_gain() {
        let (state, driver) = (RxGainState::default(), Recorder::default());

        state
            .apply(&driver, BladeRFChannel::Rx1, BladeRFRxGain::Manual(40))
            .unwrap();

        assert_eq!(
            *driver.calls.borrow(),
            [Call::Mode(RX1, BladeRFGainMode::Mgc), Call::Gain(RX1, 40)]
        );
        assert_eq!(state.manual_gain(BladeRFChannel::Rx1), Some(40));
    }

    #[test]
    fn rx_gain_agc_selects_the_loop_and_ends_the_manual_gain() {
        let (state, driver) = (RxGainState::default(), Recorder::default());
        state
            .apply(&driver, BladeRFChannel::Rx1, BladeRFRxGain::Manual(40))
            .unwrap();

        state
            .apply(
                &driver,
                BladeRFChannel::Rx1,
                BladeRFRxGain::Agc(BladeRFAgc::SlowAttack),
            )
            .unwrap();

        assert_eq!(
            driver.calls.borrow().last(),
            Some(&Call::Mode(RX1, BladeRFGainMode::SlowAttackAgc))
        );
        assert_eq!(state.manual_gain(BladeRFChannel::Rx1), None);
    }

    #[test]
    fn rx_gain_reapply_writes_the_manual_gain_again() {
        let (state, driver) = (RxGainState::default(), Recorder::default());
        state
            .apply(&driver, BladeRFChannel::Rx1, BladeRFRxGain::Manual(25))
            .unwrap();
        driver.calls.borrow_mut().clear();

        state.reapply(&driver, RX1).unwrap();

        assert_eq!(*driver.calls.borrow(), [Call::Gain(RX1, 25)]);
    }

    #[test]
    fn rx_gain_reapply_under_agc_or_on_tx_writes_nothing() {
        let (state, driver) = (RxGainState::default(), Recorder::default());
        state.record_gain(TX1, 30);

        state.reapply(&driver, RX1).unwrap();
        state.reapply(&driver, TX1).unwrap();

        assert!(driver.calls.borrow().is_empty());
    }

    #[test]
    fn rx_gain_channels_are_tracked_separately() {
        let (state, driver) = (RxGainState::default(), Recorder::default());

        state
            .apply(&driver, BladeRFChannel::Rx2, BladeRFRxGain::Manual(10))
            .unwrap();

        assert_eq!(state.manual_gain(BladeRFChannel::Rx1), None);
        assert_eq!(state.manual_gain(BladeRFChannel::Rx2), Some(10));
        state.reapply(&driver, RX2).unwrap();
        assert_eq!(driver.calls.borrow().last(), Some(&Call::Gain(RX2, 10)));
    }

    #[test]
    fn rx_gain_rejected_write_is_not_remembered() {
        let state = RxGainState::default();
        let driver = Recorder {
            reject_gain: true,
            ..Recorder::default()
        };

        let error = state
            .apply(&driver, BladeRFChannel::Rx1, BladeRFRxGain::Manual(40))
            .unwrap_err();

        assert_eq!(error, BladeRfError::Range);
        assert_eq!(state.manual_gain(BladeRFChannel::Rx1), None);
    }

    #[test]
    fn rx_gain_on_a_tx_channel_is_invalid() {
        let (state, driver) = (RxGainState::default(), Recorder::default());

        let error = state
            .apply(&driver, BladeRFChannel::Tx1, BladeRFRxGain::Manual(10))
            .unwrap_err();

        assert_eq!(error, BladeRfError::Inval);
        assert!(driver.calls.borrow().is_empty());
    }

    #[test]
    fn rx_gain_raw_calls_keep_the_bookkeeping_in_step() {
        let state = RxGainState::default();

        state.record_gain(RX1, 33);
        assert_eq!(state.manual_gain(BladeRFChannel::Rx1), Some(33));
        state.record_mode(RX1, BladeRFGainMode::Mgc);
        assert_eq!(state.manual_gain(BladeRFChannel::Rx1), Some(33));
        state.record_mode(RX1, BladeRFGainMode::FastAttackAgc);
        assert_eq!(state.manual_gain(BladeRFChannel::Rx1), None);
    }
}
