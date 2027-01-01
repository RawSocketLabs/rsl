//! The part of the codec that is made for speech (RFC 6716 section 4.2).
//!
//! A frame has pulses, which two filters turn into sound: one repeats what was heard one period of the voice before, and
//! the other gives it the sound of the vocal tract. All is computed with whole numbers, at 8, 12 or 16 kHz. For a missing frame, both filters go on
//! with what they last had.

mod fixed;
mod frame;
mod lane;
mod loss;
mod lsf;
mod noise;
mod pulses;
mod resampler;
mod stereo;
mod tables;

use core::array;
use core::mem;
use core::ops::{BitAnd, Shr};

use frame::{Frame, Link};
use lane::Lane;
use resampler::Resampler;
use stereo::{Mixer, Sound, Weights};
use tables::{COPIES_OF_2, COPIES_OF_3, Codebook, NARROW_LSF, WIDE_LSF};

use crate::range::RangeDecoder;

/// The most samples a frame has: 20 ms at 16 kHz.
const MOST_SAMPLES: usize = 320;

/// The most samples of 5 ms.
const MOST_PART: usize = MOST_SAMPLES / 4;

/// The most frames that are encoded together.
const MOST_FRAMES: usize = 3;

/// How many samples there are in a second while the sound is decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rate {
    /// 8 kHz.
    Narrow,

    /// 12 kHz.
    Medium,

    /// 16 kHz.
    Wide,
}

/// What has to be known of the frames of a packet to read them. One of the packet's frames is up to three here.
#[derive(Clone, Debug)]
pub(crate) struct Shape {
    /// The rate they were encoded with.
    pub(crate) rate: Rate,

    /// How many channels were encoded: 1 or 2.
    pub(crate) channels: usize,

    /// How many frames there are together, at most 3.
    pub(crate) frames: usize,

    /// How many parts of 5 ms each has: 2, or 4 if there is more than one.
    pub(crate) parts: usize,
}

/// Decodes frames, each of which depends on those before it.
#[derive(Clone, Debug)]
pub(crate) struct Decoder {
    /// The rate and the number of channels of the last frames, if there were any.
    last: Option<(Rate, usize)>,

    /// The sound of each channel. With two, these are the middle and the side.
    lanes: [Lane; 2],

    /// Makes left and right from the middle and the side.
    mixer: Mixer,

    /// Whether the last frame had two channels, but no side.
    had_only_middle: bool,

    /// Whether there is something left of a second channel that is no longer there, which fades out in the next frame.
    fades: bool,

    /// Brings left and right to 48 kHz.
    resamplers: [Resampler; 2],
}

/// Which frames of a channel there are.
#[derive(Clone, Copy, Debug, Default)]
struct Flags {
    /// Which have voice activity.
    active: [bool; MOST_FRAMES],

    /// Which of the packet before have a copy here, in case that it was lost.
    copied: [bool; MOST_FRAMES],
}

impl Rate {
    const fn khz(self) -> u8 {
        match self {
            Self::Narrow => 8,
            Self::Medium => 12,
            Self::Wide => 16,
        }
    }

    /// How many samples this many parts of 5 ms have.
    fn samples(self, parts: usize) -> usize {
        parts * 5 * usize::from(self.khz())
    }

    /// How many samples this many become at 48 kHz.
    fn output(self, samples: usize) -> usize {
        48 * samples / usize::from(self.khz())
    }

    const fn codebook(self) -> &'static Codebook {
        match self {
            Self::Narrow | Self::Medium => &NARROW_LSF,
            Self::Wide => &WIDE_LSF,
        }
    }
}

impl Decoder {
    pub(crate) const fn new() -> Self {
        Self {
            last: None,
            lanes: [Lane::new(), Lane::new()],
            mixer: Mixer::new(),
            had_only_middle: false,
            fades: false,
            resamplers: [Resampler::new(Rate::Narrow), Resampler::new(Rate::Narrow)],
        }
    }

    /// Decodes frames into one or two channels, which don't have to be as many as were encoded. The samples are from -1
    /// to 1 times `gain`.
    pub(crate) fn decode(
        &mut self,
        range: &mut RangeDecoder,
        shape: &Shape,
        out: &mut [&mut [f32]],
        gain: f32,
    ) {
        self.start(shape);
        let flags = Flags::read(range, shape);
        // What the last frame of each channel in this packet had.
        let mut lags = [None; 2];
        shape.skip_copies(range, &flags, &mut lags);

        let len = shape.samples();
        for index in 0..shape.frames {
            let mut sounds: [Sound; 2] = [[0; 2 + MOST_SAMPLES]; 2];
            let mut weights = Weights::default();
            let mut is_only_middle = false;
            if shape.channels == 2 {
                weights = Weights::read(range);
                is_only_middle = !flags[1].active[index] && Weights::read_only_middle(range);
                if self.had_only_middle && !is_only_middle {
                    self.lanes[1].restart();
                }
            }
            let coded = if is_only_middle { 1 } else { shape.channels };
            for channel in 0..coded {
                let link = if index == 0 {
                    Link::First
                } else if channel == 1 && self.had_only_middle {
                    Link::Gap
                } else {
                    Link::Next
                };
                let is_active = flags[channel].active[index];
                let frame = Frame::read(range, shape, is_active, link, &mut lags[channel]);
                let pulses = pulses::read(range, frame.kind, len);
                self.lanes[channel].decode(&frame, &pulses, &mut sounds[channel][2..][..len]);
            }
            self.had_only_middle = is_only_middle;
            let start = index * shape.rate.output(len);
            self.play(&mut sounds, weights, len, out, start, gain);
        }
    }

    /// Makes up a frame that is missing, of `parts` parts of 5 ms: 2 or 4. It has the rate and the channels of the last
    /// one, and there has to be one.
    pub(crate) fn conceal(&mut self, parts: usize, out: &mut [&mut [f32]], gain: f32) {
        let Some((rate, channels)) = self.last else {
            return;
        };
        let len = rate.samples(parts);
        let mut sounds: [Sound; 2] = [[0; 2 + MOST_SAMPLES]; 2];
        let coded = if self.had_only_middle { 1 } else { channels };
        for (lane, sound) in self.lanes[..coded].iter_mut().zip(&mut sounds) {
            lane.conceal(parts, &mut sound[2..][..len]);
            lane.reset_gain();
        }
        let weights = self.mixer.weights();
        self.play(&mut sounds, weights, len, out, 0, gain);
    }

    /// Turns `len` samples of the lanes into those of the output, which are put there from `start` on.
    fn play(
        &mut self,
        sounds: &mut [Sound; 2],
        weights: Weights,
        len: usize,
        out: &mut [&mut [f32]],
        start: usize,
        gain: f32,
    ) {
        let Some((rate, channels)) = self.last else {
            return;
        };
        let has_side = channels == 2;
        if has_side && out.len() == 2 {
            self.mixer.unmix(sounds, weights, rate, len);
        } else {
            self.mixer.join(&mut sounds[0], len);
        }
        let fades = mem::take(&mut self.fades);
        // The sound is one sample late, as the mixer has to know the next one.
        let [left_sound, right_sound] = sounds.each_ref().map(|sound| &sound[1..=len]);
        let [left, others @ ..] = out else {
            return;
        };
        let left = &mut left[start..][..rate.output(len)];
        self.resamplers[0].run(left_sound, left, gain);
        if let [right, ..] = others {
            let right = &mut right[start..][..rate.output(len)];
            if has_side {
                self.resamplers[1].run(right_sound, right, gain);
            } else if fades {
                self.resamplers[1].run(left_sound, right, gain);
            } else {
                right.copy_from_slice(left);
            }
        }
    }

    /// Gets ready for frames that may have another rate or number of channels than the last ones.
    fn start(&mut self, shape: &Shape) {
        let last = self.last.replace((shape.rate, shape.channels));
        let has_same_rate = last.is_some_and(|(rate, _)| rate == shape.rate);
        let channels = last.map_or(0, |(_, channels)| channels);
        if !has_same_rate {
            for lane in &mut self.lanes {
                lane.restart();
            }
            self.resamplers = [Resampler::new(shape.rate), Resampler::new(shape.rate)];
        }
        if shape.channels > channels {
            self.lanes[1] = Lane::new();
            self.mixer.restart_side();
            self.resamplers[1] = self.resamplers[0].clone();
        }
        self.fades = has_same_rate && shape.channels < channels;
    }
}

impl Shape {
    /// How many samples each frame has.
    fn samples(&self) -> usize {
        self.rate.samples(self.parts)
    }

    /// Reads the copies of older frames. They are not used for those that are missing.
    fn skip_copies(
        &self,
        range: &mut RangeDecoder,
        flags: &[Flags; 2],
        lags: &mut [Option<i16>; 2],
    ) {
        for index in 0..self.frames {
            for channel in (0..self.channels).filter(|channel| flags[*channel].copied[index]) {
                if channel == 0 && self.channels == 2 {
                    Weights::read(range);
                    if !flags[1].copied[index] {
                        Weights::read_only_middle(range);
                    }
                }
                let has_last = index > 0 && flags[channel].copied[index - 1];
                let link = if has_last { Link::Next } else { Link::First };
                let frame = Frame::read(range, self, true, link, &mut lags[channel]);
                pulses::read(range, frame.kind, self.samples());
            }
        }
    }
}

impl Flags {
    /// Reads those of each channel.
    fn read(range: &mut RangeDecoder, shape: &Shape) -> [Self; 2] {
        let mut all = [Self::default(); 2];
        let all_coded = &mut all[..shape.channels];
        let mut has_copies = [false; 2];
        for (flags, has_copies) in all_coded.iter_mut().zip(&mut has_copies) {
            for is_active in &mut flags.active[..shape.frames] {
                *is_active = range.bit(1);
            }
            *has_copies = range.bit(1);
        }
        for (flags, _) in all_coded.iter_mut().zip(has_copies).filter(|(_, has)| *has) {
            let copied = match shape.frames {
                2 => 1 + range.symbol(&COPIES_OF_2, 8),
                3 => 1 + range.symbol(&COPIES_OF_3, 8),
                _ => 1,
            };
            flags.copied = array::from_fn(|index| copied.shr(index).bitand(1) == 1);
        }
        all
    }
}
