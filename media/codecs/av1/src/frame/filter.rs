//! The filters that run over a frame once its blocks are done.

use alloc::vec::Vec;
use core::ops::{Shl, Shr};

use media_picture::Layout;

use crate::bits::Bits;
use crate::{Error, Sequence};

/// How the edges between blocks are smoothed (`loop_filter_params`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoopFilter {
    /// How strongly vertical and horizontal edges are smoothed (`loop_filter_level`): 0 to 63. If both are 0, there is
    /// no smoothing at all.
    pub levels: [u8; 2],

    /// How strongly edges in the two color planes are smoothed.
    pub color_levels: [u8; 2],

    /// How much more is kept of what looks like a detail (`loop_filter_sharpness`): 0 to 7.
    pub sharpness: u8,

    /// Whether the numbers below count (`loop_filter_delta_enabled`). They are kept for later frames even if not.
    pub has_changes: bool,

    /// What is added to the level of blocks that are predicted from the frame itself, and from each of its references
    /// (`loop_filter_ref_deltas`).
    pub reference_changes: [i8; 8],

    /// What is added to the level of blocks that move like the whole frame, and of others (`loop_filter_mode_deltas`).
    pub mode_changes: [i8; 2],
}

/// How ringing around edges is reduced (`cdef_params`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Cdef {
    /// How different a sample may be to be taken into account (`CdefDamping`): 3 to 6.
    pub damping: u8,

    /// The strengths to choose from for each 64x64 samples: 1, 2, 4 or 8 of them.
    pub luma: Vec<Strength>,

    /// The same for the color planes, as many as for brightness. There are none if there is no color.
    pub chroma: Vec<Strength>,
}

/// How strongly ringing is reduced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Strength {
    /// Along the edge (`cdef_y_pri_strength`): 0 to 15.
    pub primary: u8,

    /// Next to it (`cdef_y_sec_strength`): 0, 1, 2 or 4.
    pub secondary: u8,
}

/// How lost details are brought back (`lr_params`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Restoration {
    /// With what each plane is filtered (`FrameRestorationType`).
    pub planes: [Option<Restorer>; 3],

    /// The size of the squares of brightness that have settings of their own (`LoopRestorationSize`): 64, 128 or 256.
    pub unit_size: u16,

    /// The same for the color planes, in their samples: the same size or half of it.
    pub color_unit_size: u16,
}

/// A filter that brings lost details back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Restorer {
    /// Each square says which one it uses, if any (`RESTORE_SWITCHABLE`).
    Any,

    /// One whose weights are in the stream (`RESTORE_WIENER`).
    Wiener,

    /// One that finds edges by itself (`RESTORE_SGRPROJ`).
    SelfGuided,
}

impl LoopFilter {
    /// One that does nothing. The numbers are those with which a frame starts that doesn't build on another one.
    pub(crate) const NONE: Self = Self {
        levels: [0; 2],
        color_levels: [0; 2],
        sharpness: 0,
        has_changes: false,
        reference_changes: [1, 0, 0, 0, -1, 0, -1, -1],
        mode_changes: [0; 2],
    };

    /// Reads it. `previous` is that of the reference that the frame builds on, or [`NONE`](Self::NONE).
    pub(crate) fn read(
        bits: &mut Bits<'_>,
        sequence: &Sequence,
        previous: &Self,
    ) -> Result<Self, Error> {
        let mut filter = Self {
            levels: [bits.byte(6)?, bits.byte(6)?],
            color_levels: [0; 2],
            ..*previous
        };
        if !sequence.is_gray() && filter.levels != [0; 2] {
            filter.color_levels = [bits.byte(6)?, bits.byte(6)?];
        }
        filter.sharpness = bits.byte(3)?;
        filter.has_changes = bits.flag()?;
        if filter.has_changes && bits.flag()? {
            let changes = filter.reference_changes.iter_mut();
            for change in changes.chain(&mut filter.mode_changes) {
                if bits.flag()? {
                    *change = bits.small()?;
                }
            }
        }
        Ok(filter)
    }
}

impl Cdef {
    pub(crate) fn read(bits: &mut Bits<'_>, sequence: &Sequence) -> Result<Self, Error> {
        let mut cdef = Self {
            damping: bits.byte(2)? + 3,
            luma: Vec::new(),
            chroma: Vec::new(),
        };
        for _ in 0..1_u8.shl(bits.byte(2)?) {
            cdef.luma.push(Strength::read(bits)?);
            if !sequence.is_gray() {
                cdef.chroma.push(Strength::read(bits)?);
            }
        }
        Ok(cdef)
    }
}

impl Strength {
    fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        let primary = bits.byte(4)?;
        let secondary = match bits.byte(2)? {
            3 => 4,
            strength => strength,
        };
        Ok(Self { primary, secondary })
    }
}

impl Restoration {
    pub(crate) fn read(bits: &mut Bits<'_>, sequence: &Sequence) -> Result<Option<Self>, Error> {
        let mut planes = [None; 3];
        for plane in planes.iter_mut().take(sequence.layout.planes()) {
            *plane = match bits.byte(2)? {
                0 => None,
                1 => Some(Restorer::Any),
                2 => Some(Restorer::Wiener),
                _ => Some(Restorer::SelfGuided),
            };
        }
        if planes == [None; 3] {
            return Ok(None);
        }
        let is_larger = bits.flag()?;
        let unit_size = if sequence.has_large_blocks {
            if is_larger { 256 } else { 128 }
        } else if is_larger {
            if bits.flag()? { 256 } else { 128 }
        } else {
            64
        };
        let has_color = planes[1..] != [None; 2];
        let is_halved = sequence.layout == Layout::Yuv420 && has_color && bits.flag()?;
        Ok(Some(Self {
            planes,
            unit_size,
            color_unit_size: unit_size.shr(u32::from(is_halved)),
        }))
    }
}
