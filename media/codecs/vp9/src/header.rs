//! Frame headers, their saved parameters and eight reference slots (sections 6.2, 7.2 and 8.2).

use crate::bits::Bits;
use crate::{Error, Image, LoopFilter, Quantizer, Segmentation, Tiles};

/// Reads uncompressed headers in coding order. Only the description of each reference is kept.
/// A new reader normally starts with a keyframe. An intra-only frame can start a stream
/// if it initializes the probability context it uses.
#[derive(Clone, Debug)]
pub struct Headers {
    /// Pictures that later frames can predict from or show again.
    slots: [Option<Image>; 8],

    /// The last coded picture and whether it was shown. A redisplay does not change either.
    previous: Option<(Image, bool)>,

    /// Which of the four sets of probabilities have been initialized.
    contexts: u8,

    /// Current reference and mode deltas.
    filter: LoopFilter,

    /// Segment settings last signaled, even when disabled in the preceding frame.
    segmentation: Segmentation,
}

/// The result of reading one frame. A redisplay carries no samples of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(
    clippy::large_enum_variant,
    reason = "read headers without allocating or keeping a borrow on the reader"
)]
#[non_exhaustive]
pub enum Header<'a> {
    /// A new coded frame, possibly hidden.
    New(Frame<'a>),

    /// A picture in an earlier slot is shown again.
    Again {
        /// Slot number, from 0 to 7.
        slot: u8,

        /// Description that was saved with that picture.
        image: Image,
    },
}

impl Header<'_> {
    /// Which picture this header describes, whether newly coded or repeated.
    #[must_use]
    pub const fn image(&self) -> &Image {
        match self {
            Self::New(frame) => &frame.image,
            Self::Again { image, .. } => image,
        }
    }

    /// Whether this frame produces a displayed picture.
    #[must_use]
    pub const fn is_shown(&self) -> bool {
        match self {
            Self::New(frame) => frame.is_shown,
            Self::Again { .. } => true,
        }
    }
}

/// A coded picture and the remaining parts of its frame.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent switches in the uncompressed header"
)]
#[non_exhaustive]
pub struct Frame<'a> {
    /// Whether and how this frame depends on others.
    pub kind: FrameKind,

    /// Coded size, display size and colors.
    pub image: Image,

    /// Whether this frame is displayed as soon as it is decoded.
    pub is_shown: bool,

    /// Whether the syntax can be read independently of earlier frame contexts.
    pub is_error_resilient: bool,

    /// Mask of slots that will take this picture, least significant bit first.
    pub refreshes: u8,

    /// Which contexts the header asks to reset (`reset_frame_context`).
    pub reset: u8,

    /// Context number in the bitstream, before any reset (`frame_context_idx`).
    pub selected: u8,

    /// Whether this frame updates the stored probabilities.
    pub saves_context: bool,

    /// Whether the probabilities are adapted to symbol counts for subsequent frames.
    pub is_adaptive: bool,

    /// Whether the preceding coded frame can contribute motion candidates.
    pub uses_previous_motion: bool,

    /// Block edge filter settings.
    pub filter: LoopFilter,

    /// Base quantizer and component changes.
    pub quantizer: Quantizer,

    /// How the frame is divided into areas with common parameters.
    pub segmentation: Segmentation,

    /// Arithmetic-coded header bytes, before the first tile.
    pub compressed: &'a [u8],

    /// All tile payloads and their positions, in decoding order.
    pub tiles: Tiles<'a>,
}

/// The three ways to code a new frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKind {
    /// Replaces every reference slot and resets all contexts.
    Key,

    /// Uses only spatial prediction but can leave earlier references in place.
    IntraOnly,

    /// Can predict from the pictures it names.
    Inter(Inter),
}

/// Prediction choices that apply to all blocks of an inter frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Inter {
    /// Last, golden and alternate, in that order.
    pub references: [Reference; 3],

    /// Whether motion can be accurate to eighths of a sample.
    pub is_precise: bool,

    /// Fixed interpolation filter, or `None` if each block chooses its own.
    pub filter: Option<Filter>,
}

/// A slot used for prediction, as seen by the current frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reference {
    /// Slot number.
    pub slot: u8,

    /// Its dimensions and sample format.
    pub image: Image,

    /// Direction hint as sent in the bitstream (`ref_frame_sign_bias`).
    pub sign_bias: bool,

    /// Direction used for prediction. Error resilience clears the hint (section 7.2).
    pub is_forward: bool,
}

/// How to interpolate reference samples at fractional offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    /// The usual eight-tap filter.
    Normal,

    /// Smoother eight-tap filter.
    Smooth,

    /// Sharper eight-tap filter.
    Sharp,

    /// Linear in each direction.
    Bilinear,
}

impl Default for Headers {
    fn default() -> Self {
        Self::new()
    }
}

impl Headers {
    /// No saved headers or initialized probability tables.
    #[must_use]
    pub fn new() -> Self {
        Self {
            slots: [None; 8],
            previous: None,
            contexts: 0,
            filter: LoopFilter::INITIAL,
            segmentation: Segmentation::default(),
        }
    }

    /// Description of the picture in this slot, if known.
    #[must_use]
    pub fn slot(&self, number: u8) -> Option<Image> {
        self.slots.get(usize::from(number)).copied().flatten()
    }

    /// Reads one frame, as returned by [`Frames`](crate::Frames). Checks the uncompressed header,
    /// padding and tile lengths. The compressed header and tiles are borrowed without decoding.
    ///
    /// # Errors
    ///
    /// On an invalid or incomplete header, invalid lengths or unavailable references. On error
    /// nothing is changed, so a corrected frame may be retried. Start with a new reader after a gap.
    pub fn read<'a>(&mut self, bytes: &'a [u8]) -> Result<Header<'a>, Error> {
        let mut bits = Bits::new(bytes);
        if bits.byte(2)? != 2 {
            return Err(Error::Value("frame_marker"));
        }
        let profile = bits.byte(1)? + 2 * bits.byte(1)?;
        if profile == 3 {
            bits.zero()?;
        }
        if bits.flag()? {
            let slot = bits.byte(3)?;
            if bits.aligned()?.iter().any(|&byte| byte != 0) {
                return Err(Error::Value("padding_bit"));
            }
            let image = self.slot(slot).ok_or(Error::NoReference)?;
            return Ok(Header::Again { slot, image });
        }

        // The final coded byte cannot be mistaken for the marker of a superframe.
        if bytes.last().is_some_and(|last| last & 0xe0 == 0xc0) {
            return Err(Error::Value("superframe marker"));
        }
        let frame = self.frame(bits, profile)?;
        let context = 1 << frame.context();
        let initialized = self.contexts | frame.reset_mask();
        if initialized & context == 0 {
            return Err(Error::NoContext);
        }
        self.contexts = initialized;
        self.previous = Some((frame.image, frame.is_shown));
        self.filter = frame.filter;
        self.segmentation = frame.segmentation;
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if frame.refreshes & (1 << i) != 0 {
                *slot = Some(frame.image);
            }
        }
        Ok(Header::New(frame))
    }

    /// Stages the changes without touching the current tables and slots.
    fn frame<'a>(&self, mut bits: Bits<'a>, profile: u8) -> Result<Frame<'a>, Error> {
        let key = !bits.flag()?;
        let is_shown = bits.flag()?;
        let is_error_resilient = bits.flag()?;
        let intra_only = !key && !is_shown && bits.flag()?;
        let reset = if !key && !is_error_resilient {
            bits.byte(2)?
        } else {
            0
        };
        let (image, kind, refreshes) = if key || intra_only {
            let (image, refreshes) = Image::intra(&mut bits, profile, key)?;
            let kind = if key {
                FrameKind::Key
            } else {
                FrameKind::IntraOnly
            };
            (image, kind, refreshes)
        } else {
            self.inter(&mut bits, profile, is_error_resilient)?
        };

        let saves_context = !is_error_resilient && bits.flag()?;
        let is_adaptive = !is_error_resilient && !bits.flag()?;
        let selected = bits.byte(2)?;
        let independent = key || intra_only || is_error_resilient;
        let uses_previous_motion = !independent
            && self.previous.is_some_and(|(previous, shown)| {
                shown
                    && image.format.width == previous.format.width
                    && image.format.height == previous.format.height
            });
        let (mut filter, mut segmentation) = if independent {
            (LoopFilter::INITIAL, Segmentation::default())
        } else {
            (self.filter, self.segmentation)
        };
        filter.update(&mut bits)?;
        let quantizer = Quantizer::read(&mut bits)?;
        segmentation.update(&mut bits)?;
        let (compressed, tiles) = Tiles::read(bits, image)?;
        Ok(Frame {
            kind,
            image,
            is_shown,
            is_error_resilient,
            refreshes,
            reset,
            selected,
            saves_context,
            is_adaptive,
            uses_previous_motion,
            filter,
            quantizer,
            segmentation,
            compressed,
            tiles,
        })
    }

    fn inter(
        &self,
        bits: &mut Bits<'_>,
        profile: u8,
        resilient: bool,
    ) -> Result<(Image, FrameKind, u8), Error> {
        let refreshes = bits.byte(8)?;
        let (previous, _) = self.previous.ok_or(Error::NoReference)?;
        let mut reference = || {
            let slot = bits.byte(3)?;
            let image = self.slot(slot).ok_or(Error::NoReference)?;
            let sign_bias = bits.flag()?;
            Ok::<_, Error>(Reference {
                slot,
                image,
                sign_bias,
                is_forward: !resilient && sign_bias,
            })
        };
        let references = [reference()?, reference()?, reference()?];
        let image = Image::inter(bits, profile, previous, &references)?;
        let is_precise = bits.flag()?;
        let filter = if bits.flag()? {
            None
        } else {
            let filters = [
                Filter::Smooth,
                Filter::Normal,
                Filter::Sharp,
                Filter::Bilinear,
            ];
            Some(filters[usize::from(bits.byte(2)?)])
        };
        let inter = Inter {
            references,
            is_precise,
            filter,
        };
        Ok((image, FrameKind::Inter(inter), refreshes))
    }
}

impl Frame<'_> {
    /// Which probabilities the frame actually uses after `setup_past_independence`.
    #[must_use]
    pub const fn context(&self) -> u8 {
        if self.is_error_resilient || !matches!(self.kind, FrameKind::Inter(_)) {
            0
        } else {
            self.selected
        }
    }

    /// Mask of contexts reset to the default probabilities before the frame is read.
    #[must_use]
    pub const fn reset_mask(&self) -> u8 {
        if self.is_error_resilient || matches!(self.kind, FrameKind::Key) {
            15
        } else if matches!(self.kind, FrameKind::IntraOnly) {
            match self.reset {
                3 => 15,
                2 if self.selected < 4 => 1 << self.selected,
                _ => 0,
            }
        } else {
            0
        }
    }
}
