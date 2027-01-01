//! Makes the sound of one channel from its frames (RFC 6716 section 4.2.7.9).

use core::ops::Shl;

use super::MOST_SAMPLES;
use super::fixed::{inverse, quotient, scale};
use super::frame::{Frame, Kind, Pitch};
use super::loss::{Continuation, Energy};
use super::lsf::{Lsf, MOST_ORDER};
use super::noise::Background;
use super::pulses::Pulses;

/// What a channel keeps from one frame for the next.
#[derive(Clone, Debug)]
pub(super) struct Lane {
    /// The sound of the last 20 ms, at its rate.
    history: [i16; MOST_SAMPLES],

    /// The last samples before the gain, Q14.
    last: [i32; MOST_ORDER],

    /// The last gain, Q16.
    gain: i32,

    /// The same as it is stored.
    gain_step: i32,

    /// The filter of the last frame, if there was one.
    lsf: Option<Lsf>,

    /// What the last frame sounded like.
    kind: Kind,

    /// How loud the last frame was, if it was missing.
    lost: Option<Energy>,

    /// In case that the next is missing.
    continuation: Continuation,

    /// The noise to add to that.
    background: Background,
}

impl Lane {
    pub(super) const fn new() -> Self {
        Self {
            history: [0; MOST_SAMPLES],
            last: [0; MOST_ORDER],
            gain: 1 << 16,
            gain_step: 10,
            lsf: None,
            kind: Kind::NONE,
            lost: None,
            continuation: Continuation::new(),
            background: Background::new(),
        }
    }

    /// Forgets the sound, for a frame that does not go on from the last one.
    pub(super) fn restart(&mut self) {
        self.history = [0; MOST_SAMPLES];
        self.last = [0; MOST_ORDER];
        self.gain = 1 << 16;
        self.reset_gain();
        self.lsf = None;
        self.kind = Kind::NONE;
    }

    /// Forgets how the last gain was stored.
    pub(super) const fn reset_gain(&mut self) {
        self.gain_step = 10;
    }

    /// Makes the sound of a frame, which has 10 or 20 ms.
    pub(super) fn decode(&mut self, frame: &Frame, pulses: &Pulses, out: &mut [i16]) {
        let size = out.len() / frame.parts;
        // 20 ms, as with a frame that has all four parts.
        let start = 4 * size;
        let gains = frame.gains.values(frame.parts, &mut self.gain_step);
        let gains = &gains[..frame.parts];

        let mut late = frame.lsf.filter();
        let before = self.lsf.replace(frame.lsf).filter(|_| frame.blend < 4);
        let mut early = before.map(|before| frame.lsf.blend(&before, frame.blend).filter());
        let lost = self.lost.take();
        let mut faint = None;
        if lost.is_some() {
            // What the filters have from before is not what the encoder had, so they are to keep less of it.
            late.damp(63570);
            if let Some(early) = &mut early {
                early.damp(63570);
            }

            // A voice does not end at once.
            if self.kind.is_voiced() && frame.pitch.is_none() {
                faint = Some(Pitch::faint(self.continuation.lag()));
            }
        }
        let filters = [early.unwrap_or(late), late];

        // Both have what was before the frame, and then the frame.
        let mut sound = [0; 2 * MOST_SAMPLES];
        sound[..start].copy_from_slice(&self.history[..start]);
        // What the filter did not expect, Q15 relative to the gain.
        let mut residual = [0; 2 * MOST_SAMPLES];

        let mut excitation = frame.excitation(pulses);
        let source = &excitation[..out.len()];
        self.background.follow(frame, source, gains);
        self.continuation.follow(frame, source, &late, gains);
        self.kind = frame.kind;
        for (part, values) in excitation
            .chunks_exact_mut(size)
            .take(frame.parts)
            .enumerate()
        {
            let filter = &filters[part / 2];
            let gain = gains[part];
            let now = start + part * size;
            // What is kept is relative to the gain, too.
            let change = (gain != self.gain).then(|| quotient(self.gain, gain, 16));
            self.gain = gain;
            if let Some(change) = change {
                rescale(&mut self.last, change);
            }

            let faint = faint.as_ref().filter(|_| part < 2);
            if let Some(pitch) = frame.pitch.as_ref().or(faint) {
                let lag = pitch.lags[part];
                let from = now - lag - 2;
                if part == 0 || (part == 2 && early.is_some()) {
                    // The filter is a new one.
                    let mut factor = inverse(gain, 47);
                    if part == 0 {
                        factor = scale(factor, pitch.scale.into()).shl(2_u32);
                    }
                    let rest = filter.residual(&sound[from - filter.order()..now]);
                    for (value, rest) in residual[from..now].iter_mut().zip(rest) {
                        *value = scale(factor, rest.into());
                    }
                } else if let Some(change) = change {
                    rescale(&mut residual[from..now], change);
                }
                for (index, value) in (now..).zip(&mut *values) {
                    let before = residual[index - lag - 2..=index - lag + 2].iter().rev();
                    let repeated =
                        before
                            .zip(pitch.filters[part])
                            .fold(2_i32, |sum, (value, factor)| {
                                sum.wrapping_add(scale(*value, i32::from(factor) * 128))
                            });
                    *value = value.wrapping_add(repeated.shl(1_u32));
                    residual[index] = value.shl(1_u32);
                }
            }
            filter.run(&mut self.last, values, gain, &mut sound[now..][..size]);
        }

        let end = start + out.len();
        out.copy_from_slice(&sound[start..end]);
        self.history[..start].copy_from_slice(&sound[end - start..end]);
        if let Some(lost) = lost {
            lost.fade_in(out);
        }
    }

    /// Makes up the sound of a frame that is missing, of `parts` parts.
    pub(super) fn conceal(&mut self, parts: usize, out: &mut [i16]) {
        let size = out.len() / parts;
        let history = &mut self.history[..4 * size];
        let is_voiced = self.kind.is_voiced();
        let is_first = self.lost.is_none();
        let continuation = &mut self.continuation;
        let (values, filter) = continuation.next(history, parts, self.gain, is_voiced, is_first);
        for (values, out) in values.chunks(size).zip(out.chunks_mut(size)) {
            filter.run(&mut self.last, values, self.gain, out);
        }
        history.copy_within(out.len().., 0);
        let kept = history.len() - out.len();
        history[kept..].copy_from_slice(out);

        let noise = scale(self.continuation.noise(), self.gain);
        self.background.add(out, noise);
        self.lost = Some(Energy::of(out));
    }
}

/// Multiplies all values with a Q16 number.
fn rescale(values: &mut [i32], factor: i32) {
    for value in values {
        *value = scale(*value, factor);
    }
}
