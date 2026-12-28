//! Makes sound from packets.

use alloc::vec::Vec;
use core::f64::consts::LOG2_10;

use crate::celt::{self, MOST_CHANNELS, MOST_SAMPLES, Shape};
use crate::math::single;
use crate::{Bandwidth, Block, Error, Head, Mode, Output, Packet};

/// Decodes the packets of a stream, each of which depends on those before it.
///
/// Later versions will decode more. Until then, packets that need what is missing are refused with
/// [`Error::Unsupported`]: those of SILK and hybrid mode, those with empty frames, and those of more than one stream.
///
/// The output is computed with 32-bit floating-point numbers, in the same order on every machine, and so it is the
/// same on all of them.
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

    /// For the frames of CELT.
    celt: celt::Decoder,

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
        Self {
            streams: head.streams(),
            lanes: if head.pairs() > 0 { 2 } else { 1 },
            sources: head.outputs().map(source).collect(),
            gain: gain(head.gain),
            celt: celt::Decoder::new(),
            range: 0,
        }
    }

    /// Decodes the packet that is all of `bytes`, and puts its samples in place of those in `block`.
    ///
    /// Damage within a frame is no error, as nearly any bytes stand for some sound. If a frame certainly has some,
    /// [`Block::damaged`] counts it.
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
        match packet.mode() {
            Mode::Silk => return Err(Error::Unsupported("SILK")),
            Mode::Hybrid => return Err(Error::Unsupported("hybrid mode")),
            Mode::Celt => {}
        }
        if packet.frames().any(|frame| frame.len() < 2) {
            return Err(Error::Unsupported("empty frames"));
        }

        let samples = usize::from(packet.frame_samples());
        let len = packet.frames().len() * samples;
        block.start(self.sources.len(), len);
        let shape = shape(&packet);
        let mut lanes = [[0.0; MOST_SAMPLES]; MOST_CHANNELS];
        for (index, frame) in packet.frames().enumerate() {
            let [left, right] = &mut lanes;
            let mut out = [&mut left[..samples], &mut right[..samples]];
            let out = &mut out[..self.lanes];
            let outcome = self.celt.decode(frame, &shape, out, self.gain);
            self.range = outcome.state;
            if outcome.is_damaged {
                block.damaged += samples;
            }
            for (channel, source) in block.samples.chunks_exact_mut(len).zip(&self.sources) {
                if let Some(source) = *source {
                    channel[index * samples..][..samples]
                        .copy_from_slice(&lanes[source][..samples]);
                }
            }
        }
        Ok(())
    }

    /// A number that the encoder had as well after the last frame, unless something went wrong. It is 0 before the
    /// first one.
    ///
    /// Test files for decoders have it for each packet. Files to play don't.
    #[must_use]
    pub const fn final_range(&self) -> u32 {
        self.range
    }
}

/// How the frames of a packet are encoded.
fn shape(packet: &Packet) -> Shape {
    let end = match packet.bandwidth() {
        Bandwidth::Narrow => 13,
        Bandwidth::Medium | Bandwidth::Wide => 17,
        Bandwidth::SuperWide => 19,
        Bandwidth::Full => 21,
    };
    let size = match packet.frame_samples() {
        120 => 0,
        240 => 1,
        480 => 2,
        _ => 3,
    };
    Shape {
        size,
        channels: 1 + u8::from(packet.is_stereo()),
        bands: 0..end,
    }
}

/// What to multiply samples with to have them louder by this many 256ths of a decibel.
fn gain(steps: i16) -> f32 {
    // One more in the exponent of 2 are 20 log 2 decibels.
    const EXPONENT: f64 = LOG2_10 / (20.0 * 256.0);
    libm::exp2f(single(f64::from(steps) * EXPONENT))
}
