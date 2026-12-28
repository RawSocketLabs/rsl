//! One stream of a packet, with the state of both parts of the codec.

use core::mem;

use crate::celt::{self, OVERLAP, Outcome};
use crate::range::RangeDecoder;
use crate::silk;
use crate::{Bandwidth, Mode, Packet};

/// How many samples the CELT frame has that can come with a SILK frame: 5 ms.
const BRIDGE: usize = 2 * OVERLAP;

/// Sound of up to two channels for a change from one mode to another.
struct Joint([[f32; BRIDGE]; celt::MOST_CHANNELS]);

/// Decodes the frames of a stream, each of which depends on those before it.
#[derive(Clone, Debug)]
pub(crate) struct Stream {
    /// That of the last frame.
    mode: Option<Mode>,

    /// Whether the last frame was one of SILK that has a frame of CELT at its end.
    is_bridged: bool,

    /// For music.
    celt: celt::Decoder,

    /// For speech.
    silk: silk::Decoder,
}

impl Stream {
    pub(crate) fn new() -> Self {
        Self {
            mode: None,
            is_bridged: false,
            celt: celt::Decoder::new(),
            silk: silk::Decoder::new(),
        }
    }

    /// Decodes a frame of the packet, which is not of hybrid mode, to one or two channels. An empty one gets sound that
    /// is made up from what came before, and has no outcome.
    pub(crate) fn decode(
        &mut self,
        frame: &[u8],
        packet: &Packet,
        out: &mut [&mut [f32]],
        gain: f32,
    ) -> Option<Outcome> {
        // There is nothing in a single byte either.
        if frame.len() < 2 {
            self.conceal(out, gain);
            return None;
        }
        let mode = packet.mode();
        let outcome = if mode == Mode::Celt {
            self.decode_music(frame, packet, out, gain)
        } else {
            self.decode_speech(frame, packet, out, gain)
        };
        self.mode = Some(mode);
        Some(outcome)
    }

    /// Decodes a frame of CELT.
    fn decode_music(
        &mut self,
        frame: &[u8],
        packet: &Packet,
        out: &mut [&mut [f32]],
        gain: f32,
    ) -> Outcome {
        let mut joint = None;
        if self.mode == Some(Mode::Silk) && !mem::take(&mut self.is_bridged) {
            joint = Some(Joint::new(out.len(), |lanes| self.conceal(lanes, gain)));
            self.celt = celt::Decoder::new();
        }
        let outcome = self.celt.decode(frame, &packet.celt(), out, gain);
        if let Some(joint) = joint {
            joint.start(out);
        }
        outcome
    }

    /// Decodes a frame of SILK, and the frame of CELT that may come with it for a change of mode or rate (section
    /// 4.5.1).
    ///
    /// Encoders leave out the zeros at the end of SILK, so one that was cut short can't be told from a whole one.
    fn decode_speech(
        &mut self,
        frame: &[u8],
        packet: &Packet,
        out: &mut [&mut [f32]],
        gain: f32,
    ) -> Outcome {
        let was_bridged = mem::take(&mut self.is_bridged);
        let was_music = self.mode == Some(Mode::Celt);
        if was_music {
            self.silk = silk::Decoder::new();
        }
        let mut range = RangeDecoder::new(frame);
        self.silk.decode(&mut range, &packet.silk(), out, gain);
        // Anything shorter can't be a frame.
        if !range.has(17) {
            if was_music {
                Joint::new(out.len(), |lanes| self.conceal(lanes, gain)).start(out);
            }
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
        let shape = celt::Shape {
            size: 1,
            ..packet.celt()
        };
        let mut bridge = Outcome::default();
        let joint = Joint::new(out.len(), |lanes| {
            bridge = self.celt.decode(&frame[start..], &shape, lanes, gain);
        });
        // At the start, it is only heard if CELT made the sound before. If not, the state of CELT is an old one. That is
        // so if a packet was lost, and the same in libopus, while the code in RFC 6716 uses the frame anyway.
        if !is_at_start {
            joint.end(out);
        } else if was_bridged || self.mode != Some(Mode::Silk) {
            joint.start(out);
        }
        Outcome {
            state: range.state() ^ bridge.state,
            is_damaged: bridge.is_damaged,
        }
    }

    /// Makes up a frame that is missing.
    fn conceal(&mut self, out: &mut [&mut [f32]], gain: f32) {
        /// The shortest frame of SILK.
        const LEAST: usize = 480;

        if mem::take(&mut self.is_bridged) {
            self.mode = Some(Mode::Celt);
        }
        let len = out.first().map_or(0, |out| out.len());
        for start in (0..len).step_by(celt::MOST_SAMPLES) {
            let len = (len - start).min(celt::MOST_SAMPLES);
            let mut lanes = <[&mut [f32]; celt::MOST_CHANNELS]>::default();
            let count = out.len();
            for (lane, out) in lanes.iter_mut().zip(&mut *out) {
                *lane = &mut out[start..][..len];
            }
            let lanes = &mut lanes[..count];
            match self.mode {
                None => lanes.iter_mut().for_each(|lane| lane.fill(0.0)),
                Some(Mode::Celt) => self.celt.conceal(size(len), lanes, gain),
                Some(_) if len >= LEAST => self.silk.conceal(len / 240, lanes, gain),
                Some(_) => {
                    let mut sound = [[0.0; LEAST]; celt::MOST_CHANNELS];
                    let mut longer = sound.each_mut().map(|lane| &mut lane[..]);
                    self.silk.conceal(2, &mut longer[..count], gain);
                    for (lane, sound) in lanes.iter_mut().zip(&sound) {
                        lane.copy_from_slice(&sound[..len]);
                    }
                }
            }
        }
    }
}

impl Joint {
    /// For one or two channels that `fill` puts sound into.
    fn new(channels: usize, fill: impl FnOnce(&mut [&mut [f32]])) -> Self {
        let mut joint = Self([[0.0; BRIDGE]; celt::MOST_CHANNELS]);
        let mut lanes = joint.0.each_mut().map(|lane| &mut lane[..]);
        fill(&mut lanes[..channels]);
        joint
    }

    /// Lets `out` start with this sound, from which it goes over to what is there.
    fn start(&self, out: &mut [&mut [f32]]) {
        for (out, lane) in out.iter_mut().zip(&self.0) {
            let (first, second) = lane.split_at(OVERLAP);
            if out.len() < BRIDGE {
                celt::fade(first, out);
            } else {
                out[..OVERLAP].copy_from_slice(first);
                celt::fade(second, &mut out[OVERLAP..BRIDGE]);
            }
        }
    }

    /// Lets `out` go over to the second half of this sound at its end.
    fn end(mut self, out: &mut [&mut [f32]]) {
        for (out, lane) in out.iter_mut().zip(&mut self.0) {
            let second = &mut lane[OVERLAP..];
            let end = out.len() - OVERLAP;
            celt::fade(&out[end..], second);
            out[end..].copy_from_slice(second);
        }
    }
}

/// What [`celt::Shape::size`] is for a frame with this many samples.
const fn size(samples: usize) -> u8 {
    match samples {
        120 => 0,
        240 => 1,
        480 => 2,
        _ => 3,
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
        celt::Shape {
            size: size(self.frame_samples().into()),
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
