//! One stream of a packet, with the state of both parts of the codec.

use core::mem;

use crate::celt::{self, OVERLAP, Outcome};
use crate::range::RangeDecoder;
use crate::silk;
use crate::{Bandwidth, Error, Mode, Packet};

/// How many samples the CELT frame has that can come with a SILK frame: 5 ms.
const BRIDGE: usize = 2 * OVERLAP;

/// Decodes the frames of a stream, each of which depends on those before it.
#[derive(Clone, Debug)]
pub(crate) struct Stream {
    /// That of the last packet.
    mode: Option<Mode>,

    /// Whether the last frame was one of SILK that has a frame of CELT at its end.
    is_bridged: bool,

    /// For music.
    celt: celt::Decoder,

    /// For speech.
    silk: silk::Decoder,
}

impl Stream {
    pub(crate) const fn new() -> Self {
        Self {
            mode: None,
            is_bridged: false,
            celt: celt::Decoder::new(),
            silk: silk::Decoder::new(),
        }
    }

    /// Whether this version can decode the packet as the next one.
    pub(crate) fn check(&self, packet: &Packet) -> Result<(), Error> {
        let mode = packet.mode();
        if mode == Mode::Hybrid {
            return Err(Error::Unsupported("hybrid mode"));
        }
        if self.mode.is_some_and(|last| last != mode) {
            return Err(Error::Unsupported("a change between SILK and CELT"));
        }
        if packet.frames().any(|frame| frame.len() < 2) {
            return Err(Error::Unsupported("empty frames"));
        }
        Ok(())
    }

    /// Decodes a frame of the packet, which [`Stream::check`] has to be fine with. `out` is one or two channels.
    pub(crate) fn decode(
        &mut self,
        frame: &[u8],
        packet: &Packet,
        out: &mut [&mut [f32]],
        gain: f32,
    ) -> Outcome {
        let before = self.mode.replace(packet.mode());
        let was_bridged = mem::take(&mut self.is_bridged);
        if packet.mode() == Mode::Celt {
            self.celt.decode(frame, &packet.celt(), out, gain)
        } else {
            // Without any, the state of CELT is an old one. That is so if a packet was lost, and the same in libopus,
            // while the code in RFC 6716 uses the frame anyway.
            let is_ready = was_bridged || before != Some(Mode::Silk);
            self.decode_speech(frame, packet, is_ready, out, gain)
        }
    }

    /// Decodes a frame of SILK, and the frame of CELT that may come with it for a change of mode or rate (section 4.5.1).
    ///
    /// If the latter is at the start, it is only heard if CELT `is_ready`, which means that it made the sound before.
    ///
    /// Encoders leave out the zeros at the end of SILK, so one that was cut short can't be told from a whole one.
    fn decode_speech(
        &mut self,
        frame: &[u8],
        packet: &Packet,
        is_ready: bool,
        out: &mut [&mut [f32]],
        gain: f32,
    ) -> Outcome {
        let mut range = RangeDecoder::new(frame);
        self.silk.decode(&mut range, &packet.silk(), out, gain);
        // Anything shorter can't be a frame.
        if !range.has(17) {
            return Outcome {
                state: range.state(),
                is_damaged: false,
            };
        }

        let is_at_start = range.bit(1);
        let start = range.used().unsigned_abs().div_ceil(8) as usize;
        if !is_at_start {
            // It belongs to the frames of CELT that follow.
            self.celt = celt::Decoder::new();
            self.is_bridged = true;
        }
        let mut lanes = [[0.0; BRIDGE]; celt::MOST_CHANNELS];
        let shape = celt::Shape {
            size: 1,
            ..packet.celt()
        };
        let bridge = {
            let [left, right] = &mut lanes;
            let mut lanes = [&mut left[..], &mut right[..]];
            let lanes = &mut lanes[..out.len()];
            self.celt.decode(&frame[start..], &shape, lanes, gain)
        };
        for (out, lane) in out.iter_mut().zip(&mut lanes) {
            let (first, second) = lane.split_at_mut(OVERLAP);
            if !is_at_start {
                let end = out.len() - OVERLAP;
                celt::fade(&out[end..], second);
                out[end..].copy_from_slice(second);
            } else if is_ready {
                out[..OVERLAP].copy_from_slice(first);
                celt::fade(second, &mut out[OVERLAP..BRIDGE]);
            }
        }
        Outcome {
            state: range.state() ^ bridge.state,
            is_damaged: bridge.is_damaged,
        }
    }
}

impl Packet<'_> {
    /// How its frames of CELT are encoded.
    fn celt(&self) -> celt::Shape {
        let end = match self.bandwidth() {
            Bandwidth::Narrow => 13,
            Bandwidth::Medium | Bandwidth::Wide => 17,
            Bandwidth::SuperWide => 19,
            Bandwidth::Full => 21,
        };
        let size = match self.frame_samples() {
            120 => 0,
            240 => 1,
            480 => 2,
            _ => 3,
        };
        celt::Shape {
            size,
            channels: 1 + u8::from(self.is_stereo()),
            bands: 0..end,
        }
    }

    /// How its frames of SILK are encoded.
    fn silk(&self) -> silk::Shape {
        let rate = match self.bandwidth() {
            Bandwidth::Narrow => silk::Rate::Narrow,
            Bandwidth::Medium => silk::Rate::Medium,
            _ => silk::Rate::Wide,
        };
        let (frames, parts) = match self.frame_samples() {
            480 => (1, 2),
            samples => (usize::from(samples / 960), 4),
        };
        silk::Shape {
            rate,
            channels: 1 + usize::from(self.is_stereo()),
            frames,
            parts,
        }
    }
}
