//! One stream of a packet, with the state of both parts of the codec.

use core::mem;
use core::ops::{BitXorAssign, Range};

use crate::celt::{self, OVERLAP, Outcome};
use crate::range::RangeDecoder;
use crate::silk;
use crate::{Bandwidth, Mode, Packet};

/// How many samples the CELT frame has that can come with a SILK frame: 5 ms.
const BRIDGE: usize = 2 * OVERLAP;

/// A frame of CELT that lasts 5 ms and comes with one of SILK or of hybrid mode, for a change from or to CELT.
#[derive(Clone, Copy, Debug)]
struct Bridge<'a> {
    /// Whether it goes along with the start of the other frame, and not with its end.
    is_at_start: bool,

    /// All of it.
    bytes: &'a [u8],
}

/// Sound of up to two channels for a change from one mode to another.
struct Joint([[f32; BRIDGE]; celt::MOST_CHANNELS]);

/// Decodes the frames of a stream, each of which depends on those before it.
#[derive(Clone, Debug)]
pub(crate) struct Stream {
    /// That of the last frame.
    mode: Option<Mode>,

    /// Whether the last frame had a [`Bridge`] at its end.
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

    /// Decodes a frame of the packet to one or two channels, in which there are only zeros. An empty one gets sound that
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
        let mut range = RangeDecoder::new(frame);
        let outcome = if mode == Mode::Celt {
            self.decode_music(&mut range, packet, out, gain)
        } else {
            self.decode_speech(frame, &mut range, packet, out, gain)
        };
        self.mode = Some(mode);
        Some(outcome)
    }

    /// Decodes a frame that only has CELT.
    fn decode_music(
        &mut self,
        range: &mut RangeDecoder,
        packet: &Packet,
        out: &mut [&mut [f32]],
        gain: f32,
    ) -> Outcome {
        let was_bridged = mem::take(&mut self.is_bridged);
        let had_speech = matches!(self.mode, Some(Mode::Silk | Mode::Hybrid));
        let mut joint = None;
        if had_speech && !was_bridged {
            // The noise in it depends on how long it is.
            let len = BRIDGE.min(out.first().map_or(0, |out| out.len()));
            joint = Some(Joint::new(out.len(), |lanes| {
                part(lanes, 0..len, |lanes| self.conceal(lanes, gain));
            }));
            self.celt = celt::Decoder::new();
        }
        let outcome = self.celt.decode(range, &packet.celt(), out, gain);
        if let Some(joint) = joint {
            joint.start(out);
        }
        outcome
    }

    /// Decodes a frame of SILK, what CELT adds to it in hybrid mode, and the frame of CELT that may come with it for a
    /// change of mode or rate.
    fn decode_speech(
        &mut self,
        frame: &[u8],
        range: &mut RangeDecoder,
        packet: &Packet,
        out: &mut [&mut [f32]],
        gain: f32,
    ) -> Outcome {
        let was_bridged = mem::take(&mut self.is_bridged);
        let was_music = self.mode == Some(Mode::Celt);
        if was_music {
            self.silk = silk::Decoder::new();
        }
        self.silk.decode(range, &packet.silk(), out, gain);

        let bridge = Bridge::read(range, frame, packet.mode());
        let shape = celt::Shape {
            size: 1,
            bands: 0..packet.celt().bands.end,
            ..packet.celt()
        };
        let mut joint = None;
        let mut bridge_outcome = Outcome::default();
        match bridge {
            Some(Bridge {
                is_at_start: true,
                bytes,
            }) => {
                let range = &mut RangeDecoder::new(bytes);
                let sound = Joint::new(out.len(), |lanes| {
                    bridge_outcome = self.celt.decode(range, &shape, lanes, gain);
                });
                // It is only heard if CELT made the sound before. If not, the state of CELT is an old one. That is so
                // if a packet was lost, and the same in libopus, while the code in RFC 6716 uses the frame anyway.
                joint = (was_bridged || self.mode != Some(Mode::Silk)).then_some(sound);
            }
            None if was_music => {
                joint = Some(Joint::new(out.len(), |lanes| self.conceal(lanes, gain)));
            }
            _ => {}
        }

        let mut outcome = if packet.mode() == Mode::Hybrid {
            // A bridge at the start of the stream is what this frame goes on from.
            let is_other = matches!(self.mode, Some(Mode::Silk | Mode::Celt));
            if is_other && !was_bridged {
                self.celt = celt::Decoder::new();
            }
            self.celt.decode(range, &packet.celt(), out, gain)
        } else {
            if self.mode == Some(Mode::Hybrid) {
                self.fade_out(&shape, out, gain);
            }
            // Encoders leave out the zeros at the end of SILK, so a frame that was cut short can't be told from a whole
            // one.
            Outcome {
                state: range.state(),
                is_damaged: false,
            }
        };

        if let Some(Bridge {
            is_at_start: false,
            bytes,
        }) = bridge
        {
            // It belongs to the frames of CELT that follow.
            self.celt = celt::Decoder::new();
            self.is_bridged = true;
            let range = &mut RangeDecoder::new(bytes);
            let sound = Joint::new(out.len(), |lanes| {
                bridge_outcome = self.celt.decode(range, &shape, lanes, gain);
            });
            sound.end(out);
        }
        if let Some(joint) = joint {
            joint.start(out);
        }
        outcome.state.bitxor_assign(bridge_outcome.state);
        outcome.is_damaged |= bridge_outcome.is_damaged;
        outcome
    }

    /// Adds the end of the last frame of CELT, which goes on for 2.5 ms.
    fn fade_out(&mut self, shape: &celt::Shape, out: &mut [&mut [f32]], gain: f32) {
        /// A frame that is silent.
        const SILENCE: &[u8] = &[0xFF, 0xFF];

        let shape = celt::Shape {
            size: 0,
            ..shape.clone()
        };
        part(out, 0..OVERLAP, |lanes| {
            let range = &mut RangeDecoder::new(SILENCE);
            self.celt.decode(range, &shape, lanes, gain);
        });
    }

    /// Makes up a frame that is missing. There are only zeros in `out`.
    fn conceal(&mut self, out: &mut [&mut [f32]], gain: f32) {
        if mem::take(&mut self.is_bridged) {
            self.mode = Some(Mode::Celt);
        }
        let Some(mode) = self.mode else {
            return;
        };
        let len = out.first().map_or(0, |out| out.len());
        for start in (0..len).step_by(celt::MOST_SAMPLES) {
            let end = len.min(start + celt::MOST_SAMPLES);
            part(out, start..end, |lanes| {
                if mode != Mode::Celt {
                    self.conceal_speech(lanes, gain);
                }
                if mode != Mode::Silk {
                    self.celt.conceal(size(end - start), lanes, gain);
                }
            });
        }
    }

    /// Makes up what SILK has in a frame of at most 20 ms.
    fn conceal_speech(&mut self, out: &mut [&mut [f32]], gain: f32) {
        /// The shortest frame of SILK.
        const LEAST: usize = 480;

        let len = out.first().map_or(0, |out| out.len());
        if len >= LEAST {
            self.silk.conceal(len / 240, out, gain);
            return;
        }
        let mut sound = [[0.0; LEAST]; celt::MOST_CHANNELS];
        let mut longer = sound.each_mut().map(|lane| &mut lane[..]);
        self.silk.conceal(2, &mut longer[..out.len()], gain);
        for (lane, sound) in out.iter_mut().zip(&sound) {
            lane.copy_from_slice(&sound[..len]);
        }
    }
}

impl<'a> Bridge<'a> {
    /// Reads whether there is one in `frame`, of which `range` had SILK so far, and takes it from what is left there
    /// (section 4.5.1).
    fn read(range: &mut RangeDecoder, frame: &'a [u8], mode: Mode) -> Option<Self> {
        let is_hybrid = mode == Mode::Hybrid;
        // Anything shorter can't be a frame.
        let least = if is_hybrid { 37 } else { 17 };
        if !range.has(least) || (is_hybrid && !range.bit(12)) {
            return None;
        }
        let is_at_start = range.bit(1);
        let used = |range: &RangeDecoder| range.used().unsigned_abs().div_ceil(8) as usize;
        let start = if is_hybrid {
            let size = range.number(256) as usize + 2;
            // No encoder writes one that is longer than what is left. Then nothing is.
            frame
                .len()
                .checked_sub(size)
                .filter(|start| *start >= used(range))
        } else {
            Some(used(range))
        };
        range.cut(start.unwrap_or(0));
        start.map(|start| Self {
            is_at_start,
            bytes: &frame[start..],
        })
    }
}

/// Has `make` put sound into only these samples of each channel.
fn part(out: &mut [&mut [f32]], samples: Range<usize>, make: impl FnOnce(&mut [&mut [f32]])) {
    let mut lanes = <[&mut [f32]; celt::MOST_CHANNELS]>::default();
    let count = out.len();
    for (lane, out) in lanes.iter_mut().zip(out) {
        *lane = &mut out[samples.clone()];
    }
    make(&mut lanes[..count]);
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
        // In hybrid mode, SILK has what is below 8 kHz.
        let start = if self.mode() == Mode::Hybrid { 17 } else { 0 };
        celt::Shape {
            size: size(self.frame_samples().into()),
            channels: 1 + u8::from(self.is_stereo()),
            bands: start..end,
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
