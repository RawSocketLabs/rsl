//! What a frame says before its samples.

mod filter;
mod grain;
mod inter;
mod motion;
mod quantizer;
mod reference;
mod segmentation;
mod size;
mod tiles;

use alloc::sync::Arc;
use core::ops::BitAnd;

use media_picture::Format;

use crate::bits::Bits;
use crate::headers::Slots;
use crate::sequence::Model;
use crate::{Error, Layer, Sequence};

pub use filter::{Cdef, LoopFilter, Restoration, Restorer, Strength};
pub use grain::{ColorGrain, Grain, GrainPoint};
pub use inter::{Filter, Inter};
pub use motion::{Motion, MotionKind};
pub use quantizer::{FilterChange, Quantizer};
pub use reference::Reference;
pub use segmentation::{Segment, Segmentation};
pub use size::Size;
pub(crate) use tiles::Group;
pub use tiles::Tiles;

/// What the header of a frame says (`uncompressed_header`, section 5.9). What it leaves out because an earlier frame says
/// it is here as well.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the format has these switches, all independent"
)]
pub struct Frame {
    /// What holds for all frames.
    pub sequence: Arc<Sequence>,

    /// To which layer it belongs.
    pub layer: Layer,

    /// On which other frames it depends.
    pub kind: FrameKind,

    /// Whether it is shown right away (`show_frame`). If the stream has several spatial layers, a moment can have such a
    /// frame in each of them, and only the one in the highest layer is meant to be seen.
    pub is_shown: bool,

    /// Whether a later header can show it (`showable_frame`).
    pub is_showable: bool,

    /// When it is shown (`frame_presentation_time`), if the stream says it: a number of [ticks](crate::Timing::tick) of
    /// which only the lowest bits are there.
    pub presentation_time: Option<u32>,

    /// Whether it can be taken apart without the frames that it depends on (`error_resilient_mode`).
    pub is_error_resilient: bool,

    /// Whether probabilities adapt to what has been read (not `disable_cdf_update`).
    pub is_adaptive: bool,

    /// Whether later frames can start with the probabilities to which they have adapted
    /// (not `disable_frame_end_update_cdf`).
    pub keeps_probabilities: bool,

    /// Whether it can have the tools for computer graphics (`allow_screen_content_tools`).
    pub has_screen_content_tools: bool,

    /// Whether blocks move by whole samples only (`force_integer_mv`), as they always do within a frame.
    pub has_integer_motion: bool,

    /// Its number (`current_frame_id`), if frames have any. It shows that others are missing, and is not checked here.
    pub id: Option<u16>,

    /// Its place in the order of showing (`OrderHint`), of which only the
    /// [lowest bits](Sequence::order_hint_bits) are there.
    pub order_hint: u8,

    /// On which of its references it builds with its probabilities and other settings (`primary_ref_frame`), as an index
    /// into [`Inter::references`]. `None` if it starts from the usual ones.
    pub primary: Option<u8>,

    /// Which of the 8 slots it goes to once it is decoded (`refresh_frame_flags`): the lowest bit stands for slot 0.
    pub refreshes: u8,

    /// Whether the frame overrides its sequence size, even if the sizes agree.
    pub(crate) has_size: bool,

    /// How large it is.
    pub size: Size,

    /// Whether blocks can be copied from another place in the frame (`allow_intrabc`). All filters are off then.
    pub has_block_copy: bool,

    /// How blocks are predicted from other frames, if they can be.
    pub inter: Option<Inter>,

    /// Where its tiles are.
    pub tiles: Tiles,

    /// How coarsely it is quantized.
    pub quantizer: Quantizer,

    /// Its segments, if it has any.
    pub segmentation: Option<Segmentation>,

    /// By which power of 2 blocks multiply their changes of the quantizer's index (`delta_q_res`). `None` if they can't
    /// change it.
    pub quantizer_change: Option<u8>,

    /// How blocks can change the strength of the loop filter, if they can.
    pub filter_change: Option<FilterChange>,

    /// Which segments lose nothing (`LosslessArray`). Without segments, all are the same.
    pub is_lossless: [bool; 8],

    /// How the edges between blocks are smoothed.
    pub loop_filter: LoopFilter,

    /// How ringing around edges is reduced, if it is.
    pub cdef: Option<Cdef>,

    /// How lost details are brought back, if they are.
    pub restoration: Option<Restoration>,

    /// How large transforms are.
    pub transforms: Transforms,

    /// Whether there are fewer kinds of transforms (`reduced_tx_set`).
    pub has_fewer_transforms: bool,

    /// What grain it gets when it is shown, if any.
    pub grain: Option<Grain>,
}

/// On which other frames a frame depends (`frame_type`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FrameKind {
    /// On none (`KEY_FRAME`). If it is shown, or when it is, nothing after it depends on anything before.
    Key,

    /// On up to 7 others (`INTER_FRAME`).
    Inter,

    /// On none, but later ones can depend on it and on others before it (`INTRA_ONLY_FRAME`).
    IntraOnly,

    /// On up to 7 others, which can be those of another stream with the same content (`SWITCH_FRAME`).
    Switch,
}

/// How large the transforms of a frame are (`TxMode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Transforms {
    /// 4x4 samples, as the frame loses nothing (`ONLY_4X4`).
    Smallest,

    /// As large as they fit into each block (`TX_MODE_LARGEST`).
    Largest,

    /// Each block says it (`TX_MODE_SELECT`).
    Any,
}

/// What the first bits of a frame header say.
pub(crate) enum Start {
    /// An earlier frame is shown now (`show_existing_frame`).
    Again {
        /// Where it is (`frame_to_show_map_idx`).
        slot: u8,

        /// When.
        presentation_time: Option<u32>,
    },

    /// There is a new one.
    New(Showing),
}

/// Of what kind a frame is, and whether it is shown.
#[derive(Clone, Copy)]
pub(crate) struct Showing {
    /// On which other frames it depends.
    kind: FrameKind,

    /// Whether it is shown right away.
    is_shown: bool,

    /// Whether a later header can show it.
    is_showable: bool,

    /// When it is shown, if the stream says it.
    presentation_time: Option<u32>,

    /// Whether it can be taken apart without the frames that it depends on.
    is_error_resilient: bool,
}

impl Start {
    pub(crate) fn read(bits: &mut Bits<'_>, sequence: &Sequence) -> Result<Self, Error> {
        if sequence.is_reduced {
            return Ok(Self::New(Showing::STILL));
        }
        if !bits.flag()? {
            return Ok(Self::New(Showing::read(bits, sequence)?));
        }
        let slot = bits.byte(3)?;
        let presentation_time = Showing::read_time(bits, sequence)?;
        if let Some(ids) = sequence.ids {
            bits.take(ids.bits.into())?;
        }
        Ok(Self::Again {
            slot,
            presentation_time,
        })
    }
}

impl Showing {
    /// What a still image has with short headers.
    const STILL: Self = Self {
        kind: FrameKind::Key,
        is_shown: true,
        is_showable: false,
        presentation_time: None,
        is_error_resilient: true,
    };

    fn read(bits: &mut Bits<'_>, sequence: &Sequence) -> Result<Self, Error> {
        let kind = match bits.byte(2)? {
            0 => FrameKind::Key,
            1 => FrameKind::Inter,
            2 => FrameKind::IntraOnly,
            _ => FrameKind::Switch,
        };
        let is_shown = bits.flag()?;
        let mut presentation_time = None;
        if is_shown {
            presentation_time = Self::read_time(bits, sequence)?;
        }
        let is_showable = if is_shown {
            kind != FrameKind::Key
        } else {
            bits.flag()?
        };
        let is_restart = kind == FrameKind::Switch || (kind == FrameKind::Key && is_shown);
        Ok(Self {
            kind,
            is_shown,
            is_showable,
            presentation_time,
            is_error_resilient: is_restart || bits.flag()?,
        })
    }

    /// Reads when a frame is shown (`temporal_point_info`), if the headers say it.
    fn read_time(bits: &mut Bits<'_>, sequence: &Sequence) -> Result<Option<u32>, Error> {
        let is_even = sequence.timing.is_some_and(|timing| timing.frame.is_some());
        let model = sequence.model.filter(|_| !is_even);
        let read = |model: Model| bits.take(model.presentation_bits.into());
        model.map(read).transpose()
    }

    pub(crate) fn is_key(self) -> bool {
        self.kind == FrameKind::Key
    }

    /// Whether all slots get the frame.
    fn refreshes_all(self) -> bool {
        self.kind == FrameKind::Switch || (self.is_key() && self.is_shown)
    }

    /// Whether the frame depends on no others.
    fn is_intra(self) -> bool {
        matches!(self.kind, FrameKind::Key | FrameKind::IntraOnly)
    }
}

impl Frame {
    /// Reads what comes after the start.
    ///
    /// `refreshes` is set to the slots that the frame goes to as soon as they are known. Slots of which the header says
    /// that they should have another frame lose theirs.
    pub(crate) fn read(
        bits: &mut Bits<'_>,
        showing: Showing,
        sequence: &Arc<Sequence>,
        layer: Layer,
        slots: &mut Slots,
        refreshes: &mut u8,
    ) -> Result<Self, Error> {
        let is_intra = showing.is_intra();
        let is_error_resilient = showing.is_error_resilient;
        let is_adaptive = !bits.flag()?;
        let has_screen_content_tools = match sequence.has_screen_content_tools {
            Some(has_tools) => has_tools,
            None => bits.flag()?,
        };
        let mut has_integer_motion = false;
        if has_screen_content_tools {
            has_integer_motion = match sequence.has_integer_motion {
                Some(is_integer) => is_integer,
                None => bits.flag()?,
            };
        }
        let id = sequence
            .ids
            .map(|ids| bits.short(ids.bits.into()))
            .transpose()?;
        let has_size =
            showing.kind == FrameKind::Switch || (!sequence.is_reduced && bits.flag()?);
        let order_hint = bits.byte(sequence.order_hint_bits.into())?;
        let mut primary = None;
        if !is_intra && !is_error_resilient {
            // The highest number stands for none.
            primary = Some(bits.byte(3)?).filter(|&primary| primary < 7);
        }
        Self::skip_removal_times(bits, sequence, layer)?;
        if !showing.refreshes_all() {
            *refreshes = bits.byte(8)?;
        }
        if showing.kind == FrameKind::IntraOnly && *refreshes == 0xFF {
            return Err(Error::Value("refresh_frame_flags"));
        }
        if (!is_intra || *refreshes != 0xFF) && is_error_resilient && sequence.order_hint_bits > 0 {
            slots.read_hints(bits, sequence)?;
        }
        let mut has_block_copy = false;
        let mut inter = None;
        let size;
        if is_intra {
            size = Size::read(bits, sequence, has_size)?;
            let is_full = size.coded_width == size.width;
            has_block_copy = has_screen_content_tools && is_full && bits.flag()?;
        } else {
            let references = Reference::read_all(bits, sequence, slots, order_hint)?;
            size = if has_size && !is_error_resilient {
                Size::read_with(bits, sequence, &references, slots)?
            } else {
                Size::read(bits, sequence, has_size)?
            };
            for reference in &references {
                let other = slots.get(reference.slot);
                if !slots.external_samples && other.is_some_and(|other| !size.can_use(&other.size))
                {
                    return Err(Error::Value("frame size"));
                }
            }
            inter = Some(Inter::read(
                bits,
                sequence,
                references,
                has_integer_motion,
                is_error_resilient,
            )?);
        }
        let keeps_probabilities = !sequence.is_reduced && is_adaptive && !bits.flag()?;
        let mut frame = Self {
            sequence: Arc::clone(sequence),
            layer,
            kind: showing.kind,
            is_shown: showing.is_shown,
            is_showable: showing.is_showable,
            presentation_time: showing.presentation_time,
            is_error_resilient,
            is_adaptive,
            keeps_probabilities,
            has_screen_content_tools,
            has_integer_motion: has_integer_motion || is_intra,
            id,
            order_hint,
            primary,
            refreshes: *refreshes,
            has_size,
            size,
            has_block_copy,
            inter,
            tiles: Tiles::read(bits, sequence, &size)?,
            quantizer: Quantizer::read(bits, sequence)?,
            segmentation: None,
            quantizer_change: None,
            filter_change: None,
            is_lossless: [false; 8],
            loop_filter: LoopFilter::NONE,
            cdef: None,
            restoration: None,
            transforms: Transforms::Smallest,
            has_fewer_transforms: false,
            grain: None,
        };
        frame.read_tools(bits, slots)?;
        Ok(frame)
    }

    /// Reads what comes after the quantizer.
    fn read_tools(&mut self, bits: &mut Bits<'_>, slots: &Slots) -> Result<(), Error> {
        let sequence = Arc::clone(&self.sequence);
        let previous = match (&self.inter, self.primary) {
            (Some(inter), Some(primary)) => {
                let slot = inter.references[usize::from(primary)].slot;
                Some(slots.frame(slot)?)
            }
            _ => None,
        };
        let segments = previous.map(|previous| previous.segments());
        self.segmentation = Segmentation::read(bits, segments)?;
        if self.quantizer.base > 0 && bits.flag()? {
            self.quantizer_change = Some(bits.byte(2)?);
            if !self.has_block_copy {
                self.filter_change = FilterChange::read(bits)?;
            }
        }
        let quantizer = self.quantizer;
        self.is_lossless = self
            .segments()
            .map(|segment| quantizer.is_lossless(&segment));
        let is_lossless = self.is_lossless == [true; 8];
        if is_lossless && self.quantizer_change.is_some() {
            return Err(Error::Value("delta_q_present"));
        }
        if !is_lossless && !self.has_block_copy {
            let previous = previous.map_or(&LoopFilter::NONE, |previous| &previous.loop_filter);
            self.loop_filter = LoopFilter::read(bits, &sequence, previous)?;
            if sequence.has_cdef {
                self.cdef = Some(Cdef::read(bits, &sequence)?);
            }
        }
        let is_exact = is_lossless && self.size.coded_width == self.size.width;
        if !is_exact && !self.has_block_copy && sequence.has_restoration {
            self.restoration = Restoration::read(bits, &sequence)?;
        }
        if !is_lossless {
            self.transforms = if bits.flag()? {
                Transforms::Any
            } else {
                Transforms::Largest
            };
        }
        if let Some(inter) = &mut self.inter {
            inter.read_modes(bits, &sequence, self.order_hint, self.is_error_resilient)?;
        }
        self.has_fewer_transforms = bits.flag()?;
        if let Some(inter) = &mut self.inter {
            let previous = previous.and_then(|previous| previous.inter.as_ref());
            inter.read_motion(bits, previous.map(|previous| &previous.motion))?;
        }
        if sequence.has_grain && (self.is_shown || self.is_showable) {
            self.grain = self.read_grain(bits, slots)?;
        }
        Ok(())
    }

    fn read_grain(&self, bits: &mut Bits<'_>, slots: &Slots) -> Result<Option<Grain>, Error> {
        if !bits.flag()? {
            return Ok(None);
        }
        let seed = bits.short(16)?;
        if self.kind != FrameKind::Inter || bits.flag()? {
            return Grain::read(bits, &self.sequence, seed).map(Some);
        }

        // Only the random numbers are others than for an earlier frame.
        let slot = bits.byte(3)?;
        let mut references = self.inter.iter().flat_map(|inter| &inter.references);
        if !references.any(|reference| reference.slot == slot) {
            return Err(Error::Value("film_grain_params_ref_idx"));
        }
        let grain = slots.frame(slot)?.grain.clone();
        Ok(grain.map(|grain| Grain { seed, ..grain }))
    }

    /// Reads past the times at which the frame leaves the buffer (`buffer_removal_time`), one for each set of layers that
    /// it belongs to.
    fn skip_removal_times(
        bits: &mut Bits<'_>,
        sequence: &Sequence,
        layer: Layer,
    ) -> Result<(), Error> {
        let Some(model) = sequence.model else {
            return Ok(());
        };
        if bits.flag()? {
            for point in &sequence.points {
                if point.has_model && layer.is_in(point.layers) {
                    bits.take(model.removal_bits.into())?;
                }
            }
        }
        Ok(())
    }

    /// What each segment is like. Without segments, there is nothing different about any.
    pub(crate) fn segments(&self) -> [Segment; 8] {
        let segments = self.segmentation.map(|segmentation| segmentation.segments);
        segments.unwrap_or_default()
    }

    /// Whether it goes to a slot once it is decoded.
    #[must_use]
    pub fn goes_to(&self, slot: u8) -> bool {
        u32::from(self.refreshes)
            .checked_shr(slot.into())
            .unwrap_or(0)
            .bitand(1)
            == 1
    }

    /// What its picture looks like.
    #[must_use]
    pub fn format(&self) -> Format {
        let mut format = self.sequence.format();
        format.width = self.size.width;
        format.height = self.size.height;
        format
    }
}
