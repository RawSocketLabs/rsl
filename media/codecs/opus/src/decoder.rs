//! Makes sound from packets.

use alloc::vec;
use alloc::vec::Vec;
use core::f64::consts::LOG2_10;
use core::ops::BitXorAssign;

use crate::math::single;
use crate::packet::Packets;
use crate::stream::Stream;
use crate::{Block, Error, Head, Output, Packet};

/// The most samples of a frame, for each channel: 60 ms.
const MOST_SAMPLES: usize = 2880;

/// Decodes the packets of a container, each of which depends on those before it.
///
/// For more than two channels, such a packet has one for each of several [streams](Head::streams), and those have one
/// or two channels each.
///
/// The output is computed with whole numbers and 32-bit floating-point numbers, in the same order on every machine, and
/// so it is the same on all of them.
#[derive(Clone, Debug)]
pub struct Decoder {
    /// What every packet has one packet for.
    streams: Vec<Stream>,

    /// How many of the streams are decoded to two channels. They come first.
    pairs: usize,

    /// Where the sound of each channel to play is from.
    outputs: Vec<Output>,

    /// What to multiply the samples with.
    gain: f32,

    /// Room for one frame of the stream with the most channels.
    sound: Vec<f32>,

    /// For [`Decoder::final_range`].
    range: u32,
}

impl Decoder {
    /// For a stream with this header.
    ///
    /// Of what the header says, the decoder applies the channels and the [gain](Head::gain). To
    /// [skip](Head::skip) the start is up to the caller, as only that knows where the stream starts.
    #[must_use]
    pub fn new(head: &Head) -> Self {
        let most_channels = if head.pairs() > 0 { 2 } else { 1 };
        Self {
            streams: vec![Stream::new(); head.streams().into()],
            pairs: head.pairs().into(),
            outputs: head.outputs().collect(),
            gain: gain(head.gain),
            sound: vec![0.0; most_channels * MOST_SAMPLES],
            range: 0,
        }
    }

    /// Decodes the packet that is all of `bytes`, and puts its samples in place of those in `block`.
    ///
    /// Damage within a frame is no error, as nearly any bytes stand for some sound. If a frame certainly has some,
    /// [`Block::damaged`] counts it. A frame of SILK that was cut short is not certain, as its last bytes can be left
    /// out if they are zero.
    ///
    /// # Errors
    ///
    /// All that [`Packet::read`] has, and [`Error::UnequalPackets`]. Nothing was decoded then, so `block` stays as it is,
    /// and the next packet is decoded as if this one had not been there.
    pub fn decode(&mut self, bytes: &[u8], block: &mut Block) -> Result<(), Error> {
        let packets = Packets::new(bytes, self.streams.len());
        let samples = Packet::samples_of(bytes)?;
        for packet in packets.clone() {
            if packet?.samples() != samples {
                return Err(Error::UnequalPackets);
            }
        }

        block.start(self.outputs.len(), samples as usize);
        self.range = 0;
        for (index, packet) in packets.enumerate() {
            // All were read before, so this can't fail anymore.
            self.decode_stream(index, &packet?, block);
        }
        Ok(())
    }

    /// Decodes the packet of one stream, and copies its sound to the channels that have it.
    fn decode_stream(&mut self, index: usize, packet: &Packet, block: &mut Block) {
        let channels = if index < self.pairs { 2 } else { 1 };
        let samples = usize::from(packet.frame_samples());
        let mut damaged = 0;
        let mut concealed = 0;
        let mut range = 0;
        for (number, frame) in packet.frames().enumerate() {
            let sound = &mut self.sound[..channels * samples];
            sound.fill(0.0);
            let (left, right) = sound.split_at_mut(samples);
            let mut out = [left, right];
            let out = &mut out[..channels];
            let outcome = self.streams[index].decode(frame, packet, out, self.gain);
            range = outcome.map_or(0, |outcome| outcome.state);
            match outcome {
                Some(outcome) if outcome.is_damaged => damaged += samples,
                Some(_) => {}
                None => concealed += samples,
            }

            let len = block.len();
            for (channel, output) in block.samples.chunks_exact_mut(len).zip(&self.outputs) {
                if let Output::Stream { stream, is_right } = *output
                    && usize::from(stream) == index
                {
                    channel[number * samples..][..samples]
                        .copy_from_slice(&self.sound[usize::from(is_right) * samples..][..samples]);
                }
            }
        }
        block.damaged = block.damaged.max(damaged);
        block.concealed = block.concealed.max(concealed);
        self.range.bitxor_assign(range);
    }

    /// A number that the encoder had as well after the last frame, unless something went wrong. It is 0 before the
    /// first one, and if the last one was empty. With several streams, it is that of each, combined by exclusive or.
    ///
    /// Test files for decoders have it for each packet. Files to play don't.
    #[must_use]
    pub const fn final_range(&self) -> u32 {
        self.range
    }
}

/// What to multiply samples with to have them louder by this many 256ths of a decibel.
fn gain(steps: i16) -> f32 {
    // One more in the exponent of 2 are 20 log 2 decibels.
    const EXPONENT: f64 = LOG2_10 / (20.0 * 256.0);
    libm::exp2f(single(f64::from(steps) * EXPONENT))
}
