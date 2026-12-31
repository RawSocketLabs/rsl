//! The samples of a picture.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

use crate::{Error, Format, Layout, Plane, PlaneMut, Range, Sample};

/// A picture whose samples are of one type. It is what a decoder writes to.
#[derive(Clone)]
pub struct Frame<S> {
    /// What is shown.
    format: Format,

    /// As many as the layout has.
    planes: Vec<Stored<S>>,
}

/// A picture, with samples of either type.
///
/// A decoder may still need it to decode others, so it is shared and can't be changed. A clone is cheap.
#[derive(Clone, Debug)]
pub enum Picture {
    /// All samples have 8 bits or fewer.
    Eight(Arc<Frame<u8>>),

    /// Some samples have more than 8 bits, or a decoder keeps them so anyway.
    Sixteen(Arc<Frame<u16>>),
}

/// How many samples of brightness are stored around those that are shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    /// On the left of each row.
    pub left: u32,

    /// On the right of each row.
    pub right: u32,

    /// Rows above.
    pub top: u32,

    /// Rows below.
    pub bottom: u32,
}

/// The samples of a plane.
#[derive(Clone)]
struct Stored<S> {
    /// All of them, one row after the other.
    samples: Vec<S>,

    /// How many a row has. Never 0.
    stride: usize,

    /// Where the first one is that is shown.
    start: usize,

    /// How many of a row are shown.
    width: usize,

    /// How many rows are shown.
    height: usize,
}

impl<S: Sample> Frame<S> {
    /// A frame whose samples are all 0. With what is hidden, it may take up to `most` bytes.
    ///
    /// # Errors
    ///
    /// If there can be no such frame, it would be too large, or the plane
    /// descriptors or their samples cannot be allocated.
    pub fn new(format: Format, hidden: Edges, most: u64) -> Result<Self, Error> {
        if format.width == 0 || format.height == 0 {
            return Err(Error::Empty);
        }
        let across = Extent::new(hidden.left, format.width, hidden.right);
        let down = Extent::new(hidden.top, format.height, hidden.bottom);
        let mut sizes = [None; 3];
        let mut left = most;
        for (plane, size) in sizes.iter_mut().enumerate().take(format.layout.planes()) {
            let bits = format.bits(plane);
            if bits == 0 || bits > S::BITS {
                return Err(Error::Bits(bits));
            }
            let (step_across, step_down) = format.layout.step(plane);
            let across = across.divided(step_across)?;
            let down = down.divided(step_down)?;
            // Neither factor has more than 34 bits.
            let bytes = u128::from(across.all) * u128::from(down.all) * u128::from(S::BITS / 8);
            let rest = u64::try_from(bytes)
                .ok()
                .and_then(|bytes| left.checked_sub(bytes));
            left = rest.ok_or(Error::TooLarge(most))?;
            *size = Some((across, down));
        }

        // Reserve both the descriptors and the samples before filling any plane.
        let mut planes = Vec::new();
        planes
            .try_reserve_exact(format.layout.planes())
            .map_err(|_| Error::Memory)?;
        let mut lengths = [0; 3];
        for ((across, down), length) in sizes.into_iter().flatten().zip(&mut lengths) {
            let (plane, count) = Stored::reserve(across, down)?;
            planes.push(plane);
            *length = count;
        }
        for (plane, count) in planes.iter_mut().zip(lengths) {
            plane.samples.resize(count, S::default());
        }
        Ok(Self { format, planes })
    }

    /// The samples of a plane that are shown. The first plane is 0, and one that is not there is empty.
    #[must_use]
    pub fn plane(&self, index: usize) -> Plane<'_, S> {
        self.planes.get(index).map_or(Plane::EMPTY, |stored| {
            let samples = &stored.samples[stored.start..];
            Plane::new(samples, stored.stride, stored.width, stored.height)
        })
    }

    /// All samples of a plane, also those that are hidden. The first plane is 0, and one that is not there is empty.
    #[must_use]
    pub fn stored(&self, index: usize) -> Plane<'_, S> {
        self.planes.get(index).map_or(Plane::EMPTY, |stored| {
            let height = stored.samples.len() / stored.stride;
            Plane::new(&stored.samples, stored.stride, stored.stride, height)
        })
    }

    /// All samples of a plane, to be changed. The first plane is 0, and one that is not there is empty.
    ///
    /// None may have more bits than [`Format::bits`] says, as what reads them may rely on that.
    #[must_use]
    pub fn stored_mut(&mut self, index: usize) -> PlaneMut<'_, S> {
        self.planes
            .get_mut(index)
            .map_or_else(PlaneMut::empty, |stored| {
                PlaneMut::new(&mut stored.samples, stored.stride)
            })
    }
}

impl<S> Frame<S> {
    /// How large it is and what its samples mean.
    #[must_use]
    pub const fn format(&self) -> &Format {
        &self.format
    }
}

/// Shows its format, not its samples.
impl<S> fmt::Debug for Frame<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Frame")
            .field("format", &self.format)
            .finish_non_exhaustive()
    }
}

impl Picture {
    /// Bytes of stored samples, including hidden edges and all color planes. This
    /// counts the picture once, regardless of how many references there are to it.
    #[must_use]
    pub fn sample_bytes(&self) -> u64 {
        fn bytes<S>(frame: &Frame<S>) -> u64 {
            // Frame::new checked the sum against the caller's u64 limit.
            frame
                .planes
                .iter()
                .map(|plane| size_of_val(plane.samples.as_slice()) as u64)
                .sum()
        }
        match self {
            Self::Eight(frame) => bytes(frame),
            Self::Sixteen(frame) => bytes(frame),
        }
    }

    /// Reuse the first plane as a full-range alpha mask. The samples are kept
    /// exactly as encoded, including hidden edges. This drops all other planes
    /// and clears the color description. It does no color or range conversion.
    ///
    /// For codecs that carry transparency in a second picture, drop the decoder
    /// and its reference slots before calling this.
    ///
    /// # Errors
    ///
    /// Returns the original picture if another strong or weak reference exists.
    pub fn try_into_alpha(mut self) -> Result<Self, Self> {
        fn keep<S>(frame: &mut Arc<Frame<S>>) -> Option<()> {
            let frame = Arc::get_mut(frame)?;
            frame.planes.truncate(1);
            let old = frame.format;
            frame.format = Format::new(old.width, old.height, Layout::Gray, old.luma_bits);
            frame.format.color.range = Range::Full;
            Some(())
        }
        let kept = match &mut self {
            Self::Eight(frame) => keep(frame),
            Self::Sixteen(frame) => keep(frame),
        };
        if kept.is_some() { Ok(self) } else { Err(self) }
    }

    /// How large it is and what its samples mean.
    #[must_use]
    pub fn format(&self) -> &Format {
        match self {
            Self::Eight(frame) => frame.format(),
            Self::Sixteen(frame) => frame.format(),
        }
    }
}

impl<S: Sample> From<Frame<S>> for Picture {
    fn from(frame: Frame<S>) -> Self {
        S::picture(Arc::new(frame))
    }
}

impl<S: Sample> From<Arc<Frame<S>>> for Picture {
    fn from(frame: Arc<Frame<S>>) -> Self {
        S::picture(frame)
    }
}

/// What is stored in one direction, and which part of it is shown.
#[derive(Clone, Copy)]
struct Extent {
    /// How many samples come before those that are shown.
    before: u64,

    /// How many are shown.
    shown: u64,

    /// How many there are.
    all: u64,
}

impl Extent {
    fn new(before: u32, shown: u32, after: u32) -> Self {
        Self {
            before: before.into(),
            shown: shown.into(),
            all: u64::from(before) + u64::from(shown) + u64::from(after),
        }
    }

    /// The same in samples that each stand for `step` of these. The last one may stand for fewer.
    fn divided(self, step: u32) -> Result<Self, Error> {
        let step = u64::from(step);
        if !self.before.is_multiple_of(step) {
            return Err(Error::Edges);
        }
        Ok(Self {
            before: self.before / step,
            shown: self.shown.div_ceil(step),
            all: self.all.div_ceil(step),
        })
    }
}

impl<S: Sample> Stored<S> {
    /// Memory for this many samples, and how many that is. None are there yet.
    fn reserve(across: Extent, down: Extent) -> Result<(Self, usize), Error> {
        let size = |count: u64| usize::try_from(count).map_err(|_| Error::Memory);
        let stride = size(across.all)?;
        let count = stride.checked_mul(size(down.all)?).ok_or(Error::Memory)?;
        let mut samples = Vec::new();
        samples
            .try_reserve_exact(count)
            .map_err(|_| Error::Memory)?;
        let stored = Self {
            samples,
            stride,
            // It is one of `count`, so it can't overflow.
            start: size(down.before)? * stride + size(across.before)?,
            width: size(across.shown)?,
            height: size(down.shown)?,
        };
        Ok((stored, count))
    }
}
