//! Makes sound from packets.

use alloc::vec;
use alloc::vec::Vec;
use core::f64::consts::LOG2_10;

use crate::math::single;
use crate::stream::Stream;
use crate::{Block, Error, Head, Mode, Output, Packet};

/// The most samples of a frame, for each channel: 60 ms.
const MOST_SAMPLES: usize = 2880;

/// Decodes the packets of a stream, each of which depends on those before it.
///
/// Later versions will decode more. Until then, packets that need what is missing are refused with
/// [`Error::Unsupported`]: those of hybrid mode, and those of more than one stream.
///
/// The output is computed with whole numbers and 32-bit floating-point numbers, in the same order on every machine, and
/// so it is the same on all of them.
#[derive(Clone, Debug)]
pub struct Decoder {
    /// How many streams each packet has.
    streams: u8,

    /// How many channels the stream is decoded to.
    lanes: usize,

    /// Which of them each channel to play has, if any.
    sources: Vec<Option<usize>>,

    /// What to multiply the samples with.
    gain: f32,

    /// The first stream, which is the only one for now.
    stream: Stream,

    /// Room for one frame of all lanes.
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
        let source = |output| match output {
            Output::Stream { is_right, .. } => Some(usize::from(is_right)),
            Output::Silence => None,
        };
        let lanes = if head.pairs() > 0 { 2 } else { 1 };
        Self {
            streams: head.streams(),
            lanes,
            sources: head.outputs().map(source).collect(),
            gain: gain(head.gain),
            stream: Stream::new(),
            sound: vec![0.0; lanes * MOST_SAMPLES],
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
    /// All that [`Packet::read`] has, and [`Error::Unsupported`]. Nothing was decoded then, so `block` stays as it is,
    /// and the next packet is decoded as if this one had not been there.
    pub fn decode(&mut self, bytes: &[u8], block: &mut Block) -> Result<(), Error> {
        if self.streams > 1 {
            return Err(Error::Unsupported("more than one stream"));
        }
        let packet = Packet::read(bytes)?;
        if packet.mode() == Mode::Hybrid {
            return Err(Error::Unsupported("hybrid mode"));
        }

        let samples = usize::from(packet.frame_samples());
        let len = packet.frames().len() * samples;
        block.start(self.sources.len(), len);
        for (index, frame) in packet.frames().enumerate() {
            let (left, right) = self.sound[..self.lanes * samples].split_at_mut(samples);
            let mut out = [left, right];
            let out = &mut out[..self.lanes];
            let outcome = self.stream.decode(frame, &packet, out, self.gain);
            self.range = outcome.map_or(0, |outcome| outcome.state);
            match outcome {
                Some(outcome) if outcome.is_damaged => block.damaged += samples,
                Some(_) => {}
                None => block.concealed += samples,
            }
            for (channel, source) in block.samples.chunks_exact_mut(len).zip(&self.sources) {
                if let Some(source) = *source {
                    channel[index * samples..][..samples]
                        .copy_from_slice(&self.sound[source * samples..][..samples]);
                }
            }
        }
        Ok(())
    }

    /// A number that the encoder had as well after the last frame, unless something went wrong. It is 0 before the
    /// first one, and if the last one was empty.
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
