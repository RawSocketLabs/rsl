//! The part of the codec that is made for music and for short delays (RFC 6716 section 4.3).
//!
//! A frame has the loudness of up to 21 bands, and for each band the shape of its coefficients, from which an inverse
//! MDCT makes sound. What there are no bits for is copied from lower bands or made up from noise. For a missing frame,
//! the last period of the sound is repeated, and after a while there is only noise.

mod allocation;
mod bands;
pub(crate) mod encoder;
mod energy;
mod filter;
mod loss;
mod mdct;
mod period;
mod pulses;
mod tables;

use core::array;
use core::ops::{BitXorAssign, Range, Shl};

use allocation::{Allocation, BIT, Wishes};
use bands::{Layout, Random, Shapes, Spread};
use energy::Levels;
use filter::{Comb, Lane};
use loss::Loss;
use mdct::WINDOW;
use tables::{BANDS, EDGES};

use crate::math::{float, normalise, scale};
use crate::range::RangeDecoder;

/// How many channels a frame can have.
pub(crate) const MOST_CHANNELS: usize = 2;

/// The most samples of a frame, for each channel.
pub(crate) const MOST_SAMPLES: usize = 960;

/// Lookahead of the full-band transform in samples at 48 kHz.
const DELAY: u16 = 120;

/// How many samples a block and the one before it both have a part in.
pub(crate) const OVERLAP: usize = DELAY as usize;

/// What has to be known of a frame to read it.
#[derive(Clone, Debug)]
pub(crate) struct Shape {
    /// The frame lasts 2.5 ms times 2 to the power of this, which is at most 3.
    pub(crate) size: u8,

    /// How many channels were encoded: 1 or 2.
    pub(crate) channels: u8,

    /// Which bands there are.
    pub(crate) bands: Range<usize>,
}

/// Decodes frames, each of which depends on those before it.
#[derive(Clone, Debug)]
pub(crate) struct Decoder {
    /// The levels of the last frame, from which those of the next are guessed.
    levels: Levels,

    /// The levels of the last frames, of which the first is the later one. They are the lowest of all frames since the
    /// last one that was not split into blocks.
    last: [Levels; 2],

    /// For the noise in the next frame.
    random: Random,

    /// The filter of the last frame.
    comb: Comb,

    /// The one before that, if the last frame was so short that it did not come to use its own.
    old_comb: Comb,

    /// The sound of each channel.
    lanes: [Lane; MOST_CHANNELS],

    /// What the last block has for the next one, for each channel.
    tails: [[f32; OVERLAP]; MOST_CHANNELS],

    /// The bands of the last frame.
    bands: Range<usize>,

    /// For frames that are missing.
    loss: Loss,
}

/// How a frame went.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Outcome {
    /// The state of the range decoder at the end. The encoder had the same.
    pub(crate) state: u32,

    /// Whether the frame has something that no encoder writes.
    pub(crate) is_damaged: bool,
}

/// What the frame has for each channel.
type Coefficients = [[f32; MOST_SAMPLES]; MOST_CHANNELS];

impl Shape {
    /// How many samples each channel has.
    pub(crate) fn samples(&self) -> usize {
        OVERLAP.shl(self.size)
    }

    /// The same in steps of 2.5 ms.
    fn steps(&self) -> i32 {
        1_i32.shl(self.size)
    }

    /// Where the coefficients of a band are.
    fn place(&self, band: usize) -> Range<usize> {
        let [start, end] =
            [EDGES[band], EDGES[band + 1]].map(|edge| usize::from(edge).shl(self.size));
        start..end
    }

    /// How many coefficients each channel has in a band.
    fn width(&self, band: usize) -> i32 {
        i32::from(EDGES[band + 1] - EDGES[band]).shl(self.size)
    }

    /// How many all channels have in a band.
    fn values(&self, band: usize) -> i32 {
        i32::from(self.channels) * self.width(band)
    }
}

/// Goes over from one sound to another, of which both have [`OVERLAP`] samples (section 4.5.1.4). What comes out takes
/// the place of `to`.
pub(crate) fn fade(from: &[f32], to: &mut [f32]) {
    for ((from, to), part) in from.iter().zip(to).zip(WINDOW) {
        let part = part * part;
        *to = part * *to + (1.0 - part) * from;
    }
}

impl Decoder {
    pub(crate) fn new() -> Self {
        Self {
            levels: Levels::USUAL,
            last: [Levels::SILENCE; 2],
            random: Random(0),
            comb: Comb::OFF,
            old_comb: Comb::OFF,
            lanes: array::from_fn(|_| Lane::new()),
            tails: [[0.0; OVERLAP]; MOST_CHANNELS],
            bands: 0..0,
            loss: Loss::new(),
        }
    }

    /// Decodes what is left of a frame, and adds it to one or two channels. These don't have to be as many as were
    /// encoded. The samples are from -1 to 1 times `gain`, or a little beyond that. If the frame was damaged, they can
    /// be millions of times as loud.
    pub(crate) fn decode(
        &mut self,
        range: &mut RangeDecoder,
        shape: &Shape,
        out: &mut [&mut [f32]],
        gain: f32,
    ) -> Outcome {
        self.bands = shape.bands.clone();
        // There is nothing in a single byte.
        if range.len() < 16 {
            self.conceal(shape.size, out, gain);
            return Outcome {
                state: 0,
                is_damaged: true,
            };
        }
        self.loss.start();
        let is_silent = range.used() >= range.len() || (range.used() == 1 && range.bit(15));
        if shape.channels == 1 {
            self.levels.0[0] = self.levels.highest();
        }
        let mut comb = Comb::OFF;
        let mut blocks = 1;
        let mut coefficients = [[0.0; MOST_SAMPLES]; MOST_CHANNELS];
        if is_silent {
            range.skip_all();
            self.levels = Levels::SILENCE;
        } else {
            if shape.bands.start == 0 && range.has(16) && range.bit(1) {
                comb = Comb::read(range);
            }
            if shape.size > 0 && range.has(3) && range.bit(3) {
                blocks = 1_usize.shl(shape.size);
            }
            coefficients = self.read(range, shape, blocks);
        }

        if out.len() == 1 && shape.channels == 2 {
            let [one, other] = &mut coefficients;
            for (one, other) in one.iter_mut().zip(other) {
                *one = f32::midpoint(*one, *other);
            }
        }
        for (channel, out) in out.iter_mut().enumerate() {
            let coefficients = &coefficients[channel.min(usize::from(shape.channels) - 1)];
            let sound = self.lanes[channel].frame(shape.samples());
            let size = shape.samples() / blocks;
            for (block, sound) in sound.chunks_exact_mut(size).enumerate() {
                mdct::invert(coefficients, block, blocks, sound, &mut self.tails[channel]);
            }
            self.finish(channel, &comb, out, gain);
        }
        self.old_comb = if shape.size == 0 { self.comb } else { comb };
        self.comb = comb;
        self.remember(shape, blocks > 1);
        self.random = Random(range.state());
        Outcome {
            state: range.state(),
            is_damaged: range.is_damaged(),
        }
    }

    /// Makes up a frame that is missing, and adds it to as many channels as the last one was decoded into. It lasts
    /// 2.5 ms times 2 to the power of `size`, which is at most 3.
    pub(crate) fn conceal(&mut self, size: u8, out: &mut [&mut [f32]], gain: f32) {
        let shape = Shape {
            size,
            channels: if out.len() == 2 { 2 } else { 1 },
            bands: self.bands.clone(),
        };
        let samples = shape.samples();
        let lanes = &mut self.lanes[..out.len()];
        let repetition = self
            .loss
            .next(lanes, &mut self.levels, &shape.bands, shape.steps());
        if let Some(repetition) = repetition {
            for (channel, (lane, out)) in lanes.iter_mut().zip(out).enumerate() {
                repetition.extend(channel, lane.all(samples));
                self.tails[channel] = lane.tail(samples, &self.comb);
                lane.finish(out, gain / 32768.0);
            }
            return;
        }
        let comb = self.comb;
        for (channel, out) in out.iter_mut().enumerate() {
            let amplitudes = self.levels.amplitudes(channel, &shape.bands);
            let mut coefficients = [0.0; MOST_SAMPLES];
            for band in shape.bands.clone() {
                let values = &mut coefficients[shape.place(band)];
                self.random.fill(values);
                normalise(values, amplitudes[band]);
            }
            let sound = self.lanes[channel].frame(samples);
            mdct::invert(&coefficients, 0, 1, sound, &mut self.tails[channel]);
            self.finish(channel, &comb, out, gain);
        }
        self.old_comb = comb;
    }

    /// Reads all that follows the first flags.
    fn read(&mut self, range: &mut RangeDecoder, shape: &Shape, blocks: usize) -> Coefficients {
        let is_alone = range.has(3) && range.bit(3);
        if let Some(missing) = self.loss.frames(shape.steps())
            && !is_alone
        {
            self.levels.recover(&self.last, shape, missing);
        }
        self.levels.read(range, shape, is_alone);
        let layout = Layout::read(range, shape, blocks);
        let wishes = Wishes::read(range, shape);
        let bits = range.len() * BIT - range.used_eighths() - 1;
        let size = i32::from(shape.size);
        let has_flag = blocks > 1 && size >= 2 && bits >= (size + 2) * BIT;
        let kept = if has_flag { BIT } else { 0 };
        let allocation = Allocation::new(range, shape, &wishes, bits - kept);
        self.levels.refine(range, shape, &allocation.precision);

        let end = range.len() * BIT - kept;
        let mut shapes = Shapes::read(range, shape, &layout, &allocation, end, &mut self.random);
        let is_filled = has_flag && range.raw(1) == 1;
        self.levels.finish(range, shape, &allocation.precision);
        if is_filled {
            shapes.fill_holes(
                shape,
                &allocation,
                &self.levels,
                &self.last,
                &mut self.random,
            );
        }
        for (channel, values) in shapes
            .values
            .iter_mut()
            .enumerate()
            .take(shape.channels.into())
        {
            let amplitudes = self.levels.amplitudes(channel, &shape.bands);
            for band in shape.bands.clone() {
                scale(&mut values[shape.place(band)], amplitudes[band]);
            }
        }
        shapes.values
    }

    /// Filters the sound of a channel, and adds it to `out`.
    fn finish(&mut self, channel: usize, comb: &Comb, out: &mut [f32], gain: f32) {
        let lane = &mut self.lanes[channel];
        lane.filter(0, OVERLAP, &self.old_comb, &self.comb);
        if out.len() > OVERLAP {
            lane.filter(OVERLAP, out.len(), &self.comb, comb);
        }
        lane.finish(out, gain / 32768.0);
    }

    /// Keeps the levels for the next frames.
    fn remember(&mut self, shape: &Shape, has_blocks: bool) {
        if shape.channels == 1 {
            self.levels.0[1] = self.levels.0[0];
        }
        if has_blocks {
            self.last[0] = self.last[0].with(&self.levels, f32::min);
        } else {
            self.last = [self.levels, self.last[0]];
        }
        self.loss.end(&self.levels, shape.steps());
        self.levels.set_others(&shape.bands, 0.0);
        for last in &mut self.last {
            last.set_others(&shape.bands, -28.0);
        }
    }
}

impl Comb {
    /// Reads one that is on.
    fn read(range: &mut RangeDecoder) -> Self {
        let octave = range.number(6);
        let period = 16_u32.shl(octave) + range.raw(4 + octave) - 1;
        let gain = range.raw(3) + 1;
        let form = if range.has(2) {
            range.symbol(&[2, 1, 0], 2)
        } else {
            0
        };
        Self::new(period as usize, 0.09375 * float(gain.cast_signed()), form)
    }
}

impl Layout {
    fn read(range: &mut RangeDecoder, shape: &Shape, blocks: usize) -> Self {
        let splits = Self::read_splits(range, shape, blocks > 1);
        let mut spread = Spread::Normal;
        if range.has(4) {
            spread = match range.symbol(&[25, 23, 2, 0], 5) {
                0 => Spread::None,
                1 => Spread::Light,
                2 => Spread::Normal,
                _ => Spread::Aggressive,
            };
        }
        Self {
            spread,
            blocks,
            splits,
        }
    }

    /// Reads [`Layout::splits`] (section 4.3.4.5).
    fn read_splits(range: &mut RangeDecoder, shape: &Shape, has_blocks: bool) -> [i8; BANDS] {
        /// By frame length, whether there are blocks, which of two choices the frame makes, and whether the band is
        /// changed.
        const CHOICES: [[[[i8; 2]; 2]; 2]; 4] = [
            [[[0, -1], [0, -1]], [[0, -1], [0, -1]]],
            [[[0, -1], [0, -2]], [[1, 0], [1, -1]]],
            [[[0, -2], [0, -3]], [[2, 0], [1, -1]]],
            [[[0, -2], [0, -3]], [[3, 0], [1, -1]]],
        ];
        let choices = &CHOICES[usize::from(shape.size)][usize::from(has_blocks)];
        let mut rarity = if has_blocks { 2 } else { 4 };
        // The choice needs a bit of its own, if there is one.
        let kept = i32::from(shape.size > 0 && range.has(rarity + 1));
        let mut is_changed = false;
        let mut is_any = false;
        let mut changes = [false; BANDS];
        for band in shape.bands.clone() {
            if range.has(rarity + kept) {
                is_changed.bitxor_assign(range.bit(rarity.cast_unsigned()));
                is_any |= is_changed;
            }
            changes[band] = is_changed;
            rarity = if has_blocks { 4 } else { 5 };
        }
        let [one, other] = choices.map(|choice| choice[usize::from(is_any)]);
        let choice = kept > 0 && one != other && range.bit(1);
        let choice = choices[usize::from(choice)];
        array::from_fn(|band| choice[usize::from(changes[band])])
    }
}
