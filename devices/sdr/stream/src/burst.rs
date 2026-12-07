//! The RX stream engine's arithmetic: how a stream's packets split into bursts and fill the
//! front end's FIFO, and the burst-format word that says so. The engine's registers are
//! written by [`EngineSequence`](crate::EngineSequence), from what [`BurstPlan`] plans.
//!
//! Source: `ipblks/streams/sfe_rx_4.c` and `stream_sfetrx4_dma32.c`; `SRF4_FIFOBSZ` from
//! `device/m2_lm6_1/m2_lm6_1.c` and `device/m2_lm7_1/m2_lm7_1.c`, both 64 KiB.

use bnb::{BitEnum, bitfield, u2, u3, u10, u13};

use crate::engine::RxFormat;

/// The front end's FIFO RAM, in bytes (`SRF4_FIFOBSZ`).
const FIFO_BYTES: u32 = 0x1_0000;
/// Bytes per front-end word (`cfg_word_bytes` for `CORE_SFERX_DMA32_R0`).
const WORD_BYTES: u32 = 8;
/// Most bursts in a DMA block (`MAX_BURSTS_RX_IN_BUFF`).
const MAX_BURSTS: u32 = 32;
/// Most words in a burst, and most samples (`1 << IPBLK_PARAM_BWORDS`).
const MAX_BURST_WORDS: u32 = 1 << 13;
/// Most bursts the FIFO count field holds (`SFE_CMD_BF_BTOTAL_MASK`).
const MAX_FIFO_BURSTS: u32 = (1 << 10) - 1;

/// How a stream's packets split into bursts and fit the front end's FIFO
/// (`burst_fe_calculate`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BurstPlan {
    /// Bytes in one burst, padded to whole words.
    bytes_per_burst: u32,

    /// Bursts in one DMA block.
    bursts: u32,

    /// Samples in one burst.
    samples_per_burst: u32,

    /// Bursts the FIFO holds.
    fifo_bursts: u32,
}

impl BurstPlan {
    /// The plan for packets of `samples`, each sample `sample_bits` wide across the lanes
    /// the stream carries (`bps = chans_raw * ch_bits`: one, two or four lanes of 16 or 12
    /// bits), or `None` where libusdr returns `-EINVAL` (or would divide by zero, for
    /// packets too small to fill a word per burst).
    ///
    /// libusdr's search: the fewest bursts that divide the packet evenly, keep each burst
    /// within 8192 samples and words, leave room for two bursts in the FIFO and split the
    /// words evenly; failing an even split, the one with the least padding. Its FIFO count
    /// comes from the last burst count it tried, as here. Samples pack back to back across
    /// words.
    #[must_use]
    pub fn for_stream(samples: u32, sample_bits: u32) -> Option<Self> {
        // libusdr's 32-bit product would wrap here; no such packet fits a burst anyway.
        let words = sample_bits.checked_mul(samples)?.div_ceil(WORD_BYTES * 8);
        if words == 0 {
            return None;
        }
        let mut fifo_bursts = FIFO_BYTES / (words * WORD_BYTES);
        let mut best: Option<(u32, u32)> = None;
        let mut even = None;
        for bursts in 1..=MAX_BURSTS {
            if samples % bursts != 0 {
                continue;
            }
            let burst_words = words / bursts;
            if burst_words == 0 {
                return None;
            }
            fifo_bursts = FIFO_BYTES / (burst_words * WORD_BYTES);
            if fifo_bursts <= 1
                || samples / bursts > MAX_BURST_WORDS
                || burst_words > MAX_BURST_WORDS
            {
                continue;
            }
            if words % bursts == 0 {
                even = Some(bursts);
                break;
            }
            let padding = words.div_ceil(bursts) * bursts - words;
            if best.is_none_or(|(_, least)| padding < least) {
                best = Some((bursts, padding));
            }
        }
        let bursts = even.or(best.map(|(bursts, _)| bursts))?;
        Some(Self {
            bytes_per_burst: words.div_ceil(bursts) * WORD_BYTES,
            bursts,
            samples_per_burst: samples / bursts,
            fifo_bursts: fifo_bursts.min(MAX_FIFO_BURSTS),
        })
    }

    /// Samples in one burst.
    #[must_use]
    pub const fn samples_per_burst(&self) -> u32 {
        self.samples_per_burst
    }

    /// Bytes in one burst, padding included: a burst whose samples do not fill whole words
    /// ends in a stub.
    #[must_use]
    pub const fn bytes_per_burst(&self) -> u32 {
        self.bytes_per_burst
    }

    /// Bytes in one DMA block: what the transport delivers per packet.
    #[must_use]
    pub const fn block_bytes(&self) -> u32 {
        self.bytes_per_burst * self.bursts
    }

    /// What the front end and DMA take for this plan, packing `format` samples on `lanes`
    /// (`_configure_simple_fe_generic`, `dma_rx32_configure`).
    ///
    /// # Panics
    ///
    /// Never: a plan's counts fit their fields.
    #[must_use]
    pub fn rx_format(&self, lanes: RxLanes, format: RxSampleFormat) -> RxFormat {
        let words = self.bytes_per_burst / WORD_BYTES;
        let word = BurstFormat::new()
            .with_fifo_bursts(u10::new(
                u16::try_from(self.fifo_bursts).expect("invariant: at most 1023"),
            ))
            .with_words(u13::new(
                u16::try_from(words - 1).expect("invariant: at most 8191"),
            ))
            .with_lanes(lanes)
            .with_format(format);
        RxFormat::new(self.samples_per_burst, words, self.bursts, word.to_raw())
            .expect("invariant: a plan has at least one sample, word and burst per block")
    }
}

/// The sample format the front end packs (`IFMT_*`).
#[derive(BitEnum, Clone, Copy, Debug, PartialEq, Eq)]
#[bit_enum(u2)]
pub enum RxSampleFormat {
    /// DSP output.
    Dsp,

    /// 8 bits.
    Bits8,

    /// 12 bits.
    Bits12,

    /// 16 bits.
    Bits16,
}

/// Which raw lanes a burst carries (`IFMT_CH_*`); lane 0 is I and lane 1 Q of channel 0,
/// lanes 2 and 3 channel 1's.
#[derive(BitEnum, Clone, Copy, Debug, PartialEq, Eq)]
#[bit_enum(u3)]
pub enum RxLanes {
    /// All four.
    Lanes3210,

    /// Lanes 1 and 0: channel 0's I and Q.
    Lanes10,

    /// Capture only the in-phase component of channel 0.
    Lane0,

    /// Capture only the quadrature component of channel 0.
    Lane1,

    /// Lanes 2 and 0.
    Lanes20,

    /// Lanes 3 and 2.
    Lanes32,

    /// Capture only the in-phase component of channel 1.
    Lane2,

    /// Capture only the quadrature component of channel 1.
    Lane3,
}

/// The burst format (`FE_CMD_BURST_FORMAT`).
#[bitfield(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BurstFormat {
    /// Bursts the FIFO holds. `BTOTAL`, bits 27:18.
    #[bits(18..=27)]
    fifo_bursts: u10,

    /// Words per burst, less one. `BWORDS`, bits 17:5.
    #[bits(5..=17)]
    words: u13,

    /// The lanes. `CHFMT`, bits 4:2.
    #[bits(2..=4)]
    lanes: RxLanes,

    /// The sample format. `IFMT`, bits 1:0.
    #[bits(0..=1)]
    format: RxSampleFormat,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bits per sample of one complex channel of 16-bit lanes (`ci16`).
    const CI16: u32 = 32;
    /// Of 12-bit lanes (`ci12`).
    const CI12: u32 = 24;

    // Expected values: libusdr's arithmetic worked by hand.

    #[test]
    fn a_1024_sample_packet_is_one_4096_byte_burst() {
        let plan = BurstPlan::for_stream(1024, CI16).expect("valid");
        assert_eq!(
            plan,
            BurstPlan {
                bytes_per_burst: 4096,
                bursts: 1,
                samples_per_burst: 1024,
                fifo_bursts: 16,
            }
        );
        assert_eq!(plan.block_bytes(), 4096);
    }

    #[test]
    fn a_packet_too_big_for_one_burst_splits_evenly() {
        // 16384 samples are 8192 words: one burst would leave no FIFO room for two.
        let plan = BurstPlan::for_stream(16384, CI16).expect("valid");
        assert_eq!(
            (plan.bursts, plan.samples_per_burst, plan.bytes_per_burst),
            (2, 8192, 32768)
        );
    }

    #[test]
    fn small_packets_get_a_deep_fifo() {
        // 256 samples are 128 words: 64 bursts fit the FIFO, past the bottom 24 bits.
        let plan = BurstPlan::for_stream(256, CI16).expect("valid");
        assert_eq!((plan.bursts, plan.fifo_bursts), (1, 64));
    }

    #[test]
    fn a_packet_that_cannot_split_evenly_pads_each_burst() {
        // 16383 = 3 × 43 × 127: three bursts of 5461 samples, each 2730.5 words, so 2731.
        let plan = BurstPlan::for_stream(16383, CI16).expect("valid");
        assert_eq!(
            (plan.bursts, plan.samples_per_burst, plan.bytes_per_burst),
            (3, 5461, 21848)
        );
    }

    #[test]
    fn twelve_bit_samples_pack_three_bytes_each_across_words() {
        // 1024 samples of 24 bits are 384 words: one burst, 3072 bytes, 21 in the FIFO.
        let plan = BurstPlan::for_stream(1024, CI12).expect("valid");
        assert_eq!(
            (plan.bursts, plan.bytes_per_burst, plan.fifo_bursts),
            (1, 3072, 21)
        );
        // 1023 samples are 3069 bytes, so the burst ends in a 3-byte stub.
        let plan = BurstPlan::for_stream(1023, CI12).expect("valid");
        assert_eq!((plan.bursts, plan.bytes_per_burst), (1, 3072));
    }

    #[test]
    fn a_twelve_bit_packet_splits_by_its_own_word_count() {
        // 16384 samples are 6144 words: one burst fits 8192 words but leaves no FIFO room
        // for two (65536 / 49152 bytes), so two bursts of 3072 words.
        let plan = BurstPlan::for_stream(16384, CI12).expect("valid");
        assert_eq!(
            (plan.bursts, plan.samples_per_burst, plan.bytes_per_burst),
            (2, 8192, 24576)
        );
    }

    #[test]
    fn a_packet_too_large_to_count_is_refused() {
        assert_eq!(BurstPlan::for_stream(1 << 27, CI16), None);
    }

    #[test]
    fn the_front_end_words_are_libusdrs() {
        let plan = BurstPlan::for_stream(1024, CI16).expect("valid");
        assert_eq!(
            plan.rx_format(RxLanes::Lanes10, RxSampleFormat::Bits16),
            // 16 bursts in the FIFO, 511 words, lanes 1 and 0, 16 bits.
            RxFormat::new(1024, 512, 1, 0x0040_3fe7).expect("valid")
        );
        // `IFMT_12BIT` is 2 in bits 1:0.
        let format = BurstFormat::new()
            .with_fifo_bursts(u10::new(16))
            .with_words(u13::new(511))
            .with_lanes(RxLanes::Lanes10)
            .with_format(RxSampleFormat::Bits12);
        assert_eq!(format.to_raw(), 0x0040_3fe6);
    }
}
