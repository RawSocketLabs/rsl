//! How long the packets of an Opus stream are, up to a page with a position, and what that says about when they start.
//!
//! One that can't be read may be told by the time that the others leave. Both opening a file and going through its sound
//! need that, and have to agree.

use media_opus::Packet;

/// The lengths of packets that follow each other, in samples.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Lengths {
    /// Of all that can be read together.
    pub(crate) known: i64,

    /// How many can't be read.
    unread: i64,

    /// Of the last one that could be read, here or before them.
    pub(crate) usual: Option<i64>,

    /// Whether others are missing before one of them.
    pub(crate) is_after_loss: bool,
}

impl Lengths {
    /// The shortest frame. Every packet has a multiple of it.
    ///
    /// So less time than that between packets is none that lost ones had: RFC 7845, section 4.1. It is there in files whose
    /// times were in milliseconds before, as positions are then rounded.
    pub(crate) const STEP: i64 = 120;

    /// The longest packet.
    const MOST: i64 = Packet::MOST_SAMPLES as i64;

    /// What nearly all encoders make, which is 20 ms.
    const USUAL: i64 = 960;

    /// Those that come after one of `usual` samples, if there was any.
    pub(crate) const fn after(usual: Option<i64>) -> Self {
        Self {
            known: 0,
            unread: 0,
            usual,
            is_after_loss: false,
        }
    }

    /// Adds the next, with `None` for one that can't be read.
    pub(crate) fn add(&mut self, samples: Option<u32>) {
        if let Some(samples) = samples.map(i64::from) {
            self.known += samples;
            self.usual = Some(samples);
        } else {
            self.unread += 1;
        }
    }

    /// The position at which the first of them starts, if nothing is before them and the last is over at `position`. That
    /// is wrong if it is below zero.
    ///
    /// RFC 7845, section 4.5, has files refused whose first page has a lower position than its packets need, unless the
    /// stream ends there. All of them play here all the same, from zero on.
    pub(crate) fn start(&self, position: i64, is_last: bool) -> i64 {
        let left = position.saturating_sub(self.known);
        if left > 0 {
            left - self.unheard(left)
        } else if is_last || left > -Self::STEP {
            0
        } else {
            left
        }
    }

    /// How much of the time that those leave that can be read is that of the others. It is all of it if they can last as
    /// long and nothing else is missing. Otherwise they are taken to be like the last that can be read.
    pub(crate) fn unheard(&self, left: i64) -> i64 {
        let most = self.unread * Self::MOST;
        if self.is_after_loss || left >= most + Self::STEP {
            left.min(self.unread * self.usual.unwrap_or(Self::USUAL))
        } else {
            left.min(most)
        }
    }

    /// Splits `time` into the lengths of those that can't be read.
    pub(crate) fn split(&self, time: i64) -> impl Iterator<Item = u32> + use<> {
        let steps = (time + Self::STEP / 2) / Self::STEP;
        let count = self.unread.max(1);
        let (each, longer) = (steps / count, steps % count);
        (0..count).map(move |place| {
            let steps = each + i64::from(place < longer);
            u32::try_from(steps * Self::STEP).unwrap_or(0)
        })
    }
}
