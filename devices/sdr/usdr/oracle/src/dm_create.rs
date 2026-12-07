//! libusdr's `usdr_dm_create` TX generators (`tools/usdr_dm_create.c`, compiled whole by
//! `shim/dm_create.c`): its producer threads, run until the oracle has taken the packets it
//! wants from their ring, and its `do_transmit`, run on a TX stream the oracle created.

use std::ffi::{c_int, c_uint};
use std::sync::{Mutex, PoisonError};

use super::{EINVAL, Oracle, Stream, resume_callback_panic};

/// Serialises the tool's producers: they share the tool's globals (channel 0's ring and
/// input, the stop flag).
static TOOL: Mutex<()> = Mutex::new(());

/// Which producer thread the tool starts for a channel, with what.
#[derive(Clone, Copy, Debug)]
pub enum Producer {
    /// `freq_gen_thread_ci16`: the `ci16` tone, or the chirp when `chirp_steps` is nonzero.
    Ci16(ThreadInput),

    /// `freq_gen_thread_cf32`: the `cf32` tone, whose amplitude is `gain` as it stands.
    Cf32(ThreadInput),
}

/// The fields of the tool's `tx_thread_input_t` its generators read.
#[derive(Clone, Copy, Debug, Default)]
pub struct ThreadInput {
    /// Sample rate, for the chirp's steps (`samplerate`).
    pub samplerate: u32,

    /// Samples a packet (`samples_count`).
    pub samples: u32,

    /// dBFS for the `ci16` generators, the amplitude itself for `cf32` (`gain`).
    pub gain: f32,

    /// Start phase in turns (`start_phase`).
    pub start_phase: f64,

    /// Phase step per sample in turns (`delta_phase`).
    pub delta_phase: f64,

    /// Chirp lower frequency in Hz (`chirp_freq0`).
    pub chirp_freq0: f64,

    /// Chirp upper frequency in Hz (`chirp_freq1`).
    pub chirp_freq1: f64,

    /// Chirp steps; 0 for a tone (`chirp_steps`).
    pub chirp_steps: i32,
}

/// `struct rsl_gen` in the shim.
#[repr(C)]
struct RslGen {
    /// Producer format code, zero for ci16 and one for cf32.
    kind: c_int,

    /// Sample rate in samples per second used by the chirp generator.
    samplerate: c_uint,

    /// Number of samples generated for one packet.
    samples_count: c_uint,

    /// Gain in dBFS for ci16, linear amplitude for cf32.
    gain: f32,

    /// Initial phase in turns.
    start_phase: f64,

    /// Phase advance in turns per sample.
    delta_phase: f64,

    /// Lower chirp frequency in hertz.
    chirp_freq0: f64,

    /// Upper chirp frequency in hertz.
    chirp_freq1: f64,

    /// Number of chirp steps. Zero selects a tone.
    chirp_steps: i32,
}

unsafe extern "C" {
    fn rsl_oracle_dm_create_phase(turns: f64) -> i32;
    fn rsl_oracle_dm_create_gain(dbfs: f32) -> i16;
    fn rsl_oracle_dm_create_generate(
        g: *const RslGen,
        payload: c_uint,
        packets: c_uint,
        out: *mut u8,
        lens: *mut u32,
    ) -> c_int;
    fn rsl_oracle_dm_create_transmit(
        stream: Stream,
        g: *const RslGen,
        iterations: c_uint,
        nots: bool,
        olens: *mut c_uint,
        stopped: *mut bool,
    ) -> c_int;
}

impl Producer {
    /// The shim's description.
    const fn raw(&self) -> RslGen {
        let (kind, input) = match *self {
            Self::Ci16(input) => (0, input),
            Self::Cf32(input) => (1, input),
        };
        RslGen {
            kind,
            samplerate: input.samplerate,
            samples_count: input.samples,
            gain: input.gain,
            start_phase: input.start_phase,
            delta_phase: input.delta_phase,
            chirp_freq0: input.chirp_freq0,
            chirp_freq1: input.chirp_freq1,
            chirp_steps: input.chirp_steps,
        }
    }
}

/// The tool's `WVLT_CONVPHASE_F32_I32(turns)`.
///
/// # Safety
///
/// `turns` must be where the C conversion is defined: above -½ and at most just past 1.
#[must_use]
pub unsafe fn phase(turns: f64) -> i32 {
    // SAFETY: a pure computation; the caller keeps it defined.
    unsafe { rsl_oracle_dm_create_phase(turns) }
}

/// The tool's `ci16` gain, `DBFS_TO_AMPLITUDE(dbfs, MAX_TXGEN_CI16_AMPL)`.
///
/// # Safety
///
/// `dbfs` must be where the C conversion to `int16_t` is defined: not NaN, and not so far
/// above 0 dBFS that the gain passes 32767.
#[must_use]
pub unsafe fn gain(dbfs: f32) -> i16 {
    // SAFETY: a pure computation; the caller keeps it defined.
    unsafe { rsl_oracle_dm_create_gain(dbfs) }
}

/// Runs `producer` on channel 0 and takes `packets` packets of at most `payload` bytes
/// from its ring, each its header's length.
///
/// # Panics
///
/// If the shim fails: `payload` smaller than the producer's packet (`samples` times 4
/// bytes for `ci16`, 8 for `cf32`), a producer that posts nothing for a second or a
/// flagged packet; or if the sizes exceed `unsigned`.
#[must_use]
pub fn generate(producer: &Producer, payload: usize, packets: usize) -> Vec<Vec<u8>> {
    let raw = producer.raw();
    let mut out = vec![0; payload * packets];
    let mut lens = vec![0; packets];
    let payload_c = c_uint::try_from(payload).expect("fits unsigned");
    let packets_c = c_uint::try_from(packets).expect("fits unsigned");
    let _tool = TOOL.lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: `raw` outlives the call; `out` holds `packets` packets of `payload` bytes and
    // `lens` `packets` words, the most the shim writes.
    let errno = unsafe {
        rsl_oracle_dm_create_generate(
            &raw const raw,
            payload_c,
            packets_c,
            out.as_mut_ptr(),
            lens.as_mut_ptr(),
        )
    };
    assert_eq!(errno, 0, "the tool's producer failed");
    out.chunks(payload)
        .zip(lens)
        .map(|(packet, len)| packet[..usize::try_from(len).expect("fits")].to_vec())
        .collect()
}

/// What the tool's TX loop did on the oracle's stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transmitted {
    /// The samples each iteration sent (`do_transmit`'s `olen`; 0 sends nothing).
    pub samples: Vec<u32>,

    /// Whether the last iteration's `do_transmit` ended the loop (a failed send).
    pub stopped: bool,
}

impl Oracle {
    /// Runs the tool's TX-only loop for up to `iterations` iterations on the TX stream:
    /// `producer` on channel 0, then `do_transmit` each iteration, timed from one packet's
    /// samples on (`start_tx_delay`) or "now" with `nots`.
    ///
    /// # Errors
    ///
    /// The negative errno the shim returned (`-EINVAL` when the producer's packets exceed
    /// the stream's); `-EINVAL` with no TX stream.
    ///
    /// # Panics
    ///
    /// If `iterations` exceeds `unsigned`.
    pub fn transmit_generated(
        &mut self,
        producer: &Producer,
        iterations: usize,
        nots: bool,
    ) -> Result<Transmitted, i32> {
        let Some(stream) = self.tx else {
            return Err(-EINVAL);
        };
        let raw = producer.raw();
        let mut samples = vec![0; iterations];
        let mut stopped = false;
        let count = c_uint::try_from(iterations).expect("fits unsigned");
        let _tool = TOOL.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: `stream` is live, `raw` outlives the call, `samples`
        // holds `iterations` words, the most the shim writes, and `stopped` is valid.
        let ran = unsafe {
            rsl_oracle_dm_create_transmit(
                stream.as_ptr(),
                &raw const raw,
                count,
                nots,
                samples.as_mut_ptr(),
                &raw mut stopped,
            )
        };
        resume_callback_panic();
        let ran = usize::try_from(ran).map_err(|_| ran)?;
        samples.truncate(ran);
        Ok(Transmitted { samples, stopped })
    }
}
