//! What frames have that depend on others.

use crate::bits::Bits;
use crate::frame::{Motion, Reference};
use crate::{Error, Sequence};

/// How the blocks of a frame are predicted from others.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the format has these switches, all independent"
)]
pub struct Inter {
    /// The frames that they are predicted from. The standard calls them `LAST_FRAME`, `LAST2_FRAME`, `LAST3_FRAME`,
    /// `GOLDEN_FRAME`, `BWDREF_FRAME`, `ALTREF2_FRAME` and `ALTREF_FRAME`. The same frame can be there more than once.
    pub references: [Reference; 7],

    /// Whether blocks can move by eighths of a sample, not only by quarters (`allow_high_precision_mv`).
    pub is_precise: bool,

    /// How samples between two others are made (`interpolation_filter`). `None` if each block says it.
    pub filter: Option<Filter>,

    /// Whether blocks can be warped, or mixed with what their neighbors would make of them (`is_motion_mode_switchable`).
    pub has_motion_modes: bool,

    /// Whether motion is also predicted from that of the references (`use_ref_frame_mvs`).
    pub has_projected_motion: bool,

    /// Whether blocks can be predicted from two references at once (`reference_select`).
    pub has_pairs: bool,

    /// The two references from which blocks are predicted that say nothing but that they are (`SkipModeFrame`), as
    /// indexes into [`references`](Self::references). `None` if there are no such blocks.
    pub skip_pair: Option<[u8; 2]>,

    /// Whether blocks can be warped as the motion around them suggests (`allow_warped_motion`).
    pub has_warped_motion: bool,

    /// How the whole frame moves as compared to each of the references.
    pub motion: [Motion; 7],
}

/// How samples between two others are made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Filter {
    /// `EIGHTTAP`.
    Normal,

    /// `EIGHTTAP_SMOOTH`.
    Smooth,

    /// `EIGHTTAP_SHARP`.
    Sharp,

    /// From the two nearest ones only (`BILINEAR`).
    Linear,
}

impl Inter {
    /// Reads what comes right after the size of the frame. The rest is set later.
    pub(crate) fn read(
        bits: &mut Bits<'_>,
        sequence: &Sequence,
        references: [Reference; 7],
        has_integer_motion: bool,
        is_error_resilient: bool,
    ) -> Result<Self, Error> {
        let is_precise = !has_integer_motion && bits.flag()?;
        let is_switchable = bits.flag()?;
        let filter = (!is_switchable).then(|| Filter::read(bits)).transpose()?;
        let has_motion_modes = bits.flag()?;
        let can_project = sequence.has_projected_motion && !is_error_resilient;
        Ok(Self {
            references,
            is_precise,
            filter,
            has_motion_modes,
            has_projected_motion: can_project && bits.flag()?,
            has_pairs: false,
            skip_pair: None,
            has_warped_motion: false,
            motion: [Motion::STILL; 7],
        })
    }

    /// Reads what comes after how transforms are chosen, for a frame shown at `now`.
    pub(crate) fn read_modes(
        &mut self,
        bits: &mut Bits<'_>,
        sequence: &Sequence,
        now: u8,
        is_error_resilient: bool,
    ) -> Result<(), Error> {
        self.has_pairs = bits.flag()?;
        if self.has_pairs
            && let Some(pair) = self.nearest(sequence, now)
            && bits.flag()?
        {
            self.skip_pair = Some(pair);
        }
        self.has_warped_motion =
            !is_error_resilient && sequence.has_warped_motion && bits.flag()?;
        Ok(())
    }

    /// Reads how the whole frame moves. `previous` is that of the frame that this one builds on, if there is one.
    pub(crate) fn read_motion(
        &mut self,
        bits: &mut Bits<'_>,
        previous: Option<&[Motion; 7]>,
    ) -> Result<(), Error> {
        let previous = previous.unwrap_or(&[Motion::STILL; 7]);
        for (motion, previous) in self.motion.iter_mut().zip(previous) {
            *motion = Motion::read(bits, previous, self.is_precise)?;
        }
        Ok(())
    }

    /// The reference shown last before `now`, and the one shown first after it or else the second last before it
    /// (`skip_mode_params`). The one with the lower index comes first.
    fn nearest(&self, sequence: &Sequence, now: u8) -> Option<[u8; 2]> {
        if sequence.order_hint_bits == 0 {
            return None;
        }
        let (mut before, mut after) = (None::<(u8, u8)>, None::<(u8, u8)>);
        for (at, reference) in (0..).zip(&self.references) {
            let hint = reference.order_hint;
            let distance = sequence.distance(hint, now);
            if distance < 0 && before.is_none_or(|(_, other)| sequence.distance(hint, other) > 0) {
                before = Some((at, hint));
            } else if distance > 0
                && after.is_none_or(|(_, other)| sequence.distance(hint, other) < 0)
            {
                after = Some((at, hint));
            }
        }
        let (first, nearest) = before?;
        if after.is_none() {
            for (at, reference) in (0..).zip(&self.references) {
                let hint = reference.order_hint;
                if sequence.distance(hint, nearest) < 0
                    && after.is_none_or(|(_, other)| sequence.distance(hint, other) > 0)
                {
                    after = Some((at, hint));
                }
            }
        }
        let (second, _) = after?;
        Some([first.min(second), first.max(second)])
    }
}

impl Filter {
    fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        Ok(match bits.byte(2)? {
            0 => Self::Normal,
            1 => Self::Smooth,
            2 => Self::Sharp,
            _ => Self::Linear,
        })
    }
}
