//! What is particular to sound that is stored as Opus: a decoder that depends on what came before, and samples that are
//! not whole numbers.

use std::ops::Range;

use media_opus::{Block, Decoder, Error, Family, Head, RATE};
use media_wav::Format;

use super::pcm::Decoded;

/// The decoder of a track, with the packet it decoded last.
#[derive(Clone, Debug)]
pub(crate) struct Voice {
    decoder: Decoder,
    pub(crate) block: Block,

    /// For each channel of the new file, which of the block it is.
    order: Vec<usize>,
}

impl Voice {
    /// How many samples to decode before the first that is to be heard: a second. The 80 ms that RFC 7845 section 4.6
    /// asks for are enough for a player, but after them, music can still be off by a tenth, and speech by more, from
    /// what it is if all is decoded. After a second, it seldom is by more than the last few bits.
    pub(crate) const PREROLL: u64 = 48_000;

    /// The most bytes of a packet for each stream in it. Only one that is padded without need has more, and RFC 7845
    /// section 6 says to take it for damaged.
    const MOST_BYTES: u32 = 61_440;

    /// Bits of a sample in the new file. The sound before it was encoded seldom had more, and what the codec changes is
    /// far above the last of them.
    const BITS: u8 = 16;

    /// The largest value that a sample can have, and one more than that of the smallest without its sign.
    const LOUDEST: f32 = 32_768.0;

    /// One that has not decoded anything yet.
    pub(crate) fn new(head: &Head) -> Self {
        Self {
            decoder: Decoder::new(head),
            block: Block::new(),
            order: Self::order(head),
        }
    }

    /// What the samples of the new file are.
    pub(crate) fn format(head: &Head) -> Format {
        // Those of Vorbis, which are not the usual ones of FLAC: with five and six channels, two are behind the listener
        // and not at the sides.
        let speakers = match (head.family(), head.channels()) {
            (Family::Unknown(_), _) => None,
            (_, 1) => Some(0x4),
            (_, 2) => Some(0x3),
            (_, 3) => Some(0x7),
            (_, 4) => Some(0x33),
            (_, 5) => Some(0x37),
            (_, 6) => Some(0x3F),
            (_, 7) => Some(0x70F),
            (_, 8) => Some(0x63F),
            _ => None,
        };
        Format {
            rate: RATE,
            channels: head.channels().into(),
            bits: Self::BITS,
            speakers,
        }
    }

    /// Which channel of the source each one of the new file is. WAV and FLAC files have the front ones first, then the
    /// one for low frequencies, those behind, and those at the sides. Vorbis has the center between left and right, and
    /// the one for low frequencies at the end.
    fn order(head: &Head) -> Vec<usize> {
        let order: &[usize] = match (head.family(), head.channels()) {
            (Family::Surround, 3) => &[0, 2, 1],
            (Family::Surround, 5) => &[0, 2, 1, 3, 4],
            (Family::Surround, 6) => &[0, 2, 1, 5, 3, 4],
            (Family::Surround, 7) => &[0, 2, 1, 6, 5, 3, 4],
            (Family::Surround, 8) => &[0, 2, 1, 7, 5, 6, 3, 4],
            (_, channels) => return (0..channels.into()).collect(),
        };
        order.to_vec()
    }

    /// How many channels are decoded for a packet, whether they are played or not.
    pub(crate) fn width(head: &Head) -> u64 {
        let decoded = u64::from(head.streams()) + u64::from(head.pairs());
        decoded.max(head.channels().into())
    }

    /// The most bytes that a packet may have.
    pub(crate) fn most_bytes(head: &Head) -> u32 {
        Self::MOST_BYTES * u32::from(head.streams())
    }

    /// Decodes the next packet.
    pub(crate) fn decode(&mut self, packet: &[u8]) -> Result<(), Error> {
        self.decoder.decode(packet, &mut self.block)
    }

    /// How many of these samples, in all channels, are louder than the new file has numbers for.
    pub(crate) fn clipped(&self, taken: Range<usize>) -> u64 {
        let samples = self
            .block
            .channels()
            .flat_map(|channel| &channel[taken.clone()]);
        let loud = samples.filter(|&&sample| {
            let sample = Self::scaled(sample);
            !(-Self::LOUDEST..Self::LOUDEST).contains(&sample)
        });
        loud.count() as u64
    }

    /// Puts all samples of the packet into `output`, in the order of the new file. Those that are too loud become the
    /// loudest there are.
    pub(crate) fn put(&self, output: &mut Decoded) {
        let channels = self.order.iter().map(|&index| self.block.channel(index));
        let values = channels.flatten().map(|&sample| {
            let sample = Self::scaled(sample).clamp(-Self::LOUDEST, Self::LOUDEST - 1.0);
            #[expect(
                clippy::cast_possible_truncation,
                reason = "it is a whole number of 16 bits"
            )]
            let sample = sample as i32;
            sample
        });
        output.set(self.block.len(), values);
    }

    /// A sample as a whole number of the new file, however loud it is.
    fn scaled(sample: f32) -> f32 {
        (sample * Self::LOUDEST).round_ties_even()
    }
}
