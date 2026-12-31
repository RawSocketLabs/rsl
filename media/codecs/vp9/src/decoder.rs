//! Complete frames in decoding order, with transactional updates to the eight slots.

use alloc::sync::Arc;
use alloc::vec::Vec;

use media_picture::{Edges, Format, Frame as Samples, Picture, Sample};

use crate::adapt::Observed;
use crate::block::{Blocks, Grid};
use crate::coefficients::Scales;
use crate::defaults::INITIAL;
use crate::probabilities::Probabilities;
use crate::{Coding, Error, Frame, FrameKind, Header, Headers, Image};

/// A picture to display, either newly decoded or repeated from a reference slot.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Shown {
    /// Samples at coded resolution. For RGB the planes are green, blue and red.
    pub picture: Picture,

    /// Colors, coded size and preferred display size of this picture.
    pub image: Image,
}

/// VP9 picture decoder. Feed every frame of each packet in coding order, including hidden ones.
/// The decoder keeps eight picture slots and four independent sets of probabilities.
pub struct Decoder {
    /// Stream state corresponding to pictures that decoded successfully.
    headers: Headers,

    /// Distinct frame buffers can be shared by any number of slots.
    slots: [Option<Picture>; 8],

    /// Saved probability tables. The headers check that a context is initialized before use.
    contexts: [Probabilities; 4],

    /// Storage limit supplied by the caller.
    most: u64,
}

impl Decoder {
    /// Allow up to `most` bytes for sample buffers, saved pictures and variable-size
    /// scratch space together. This excludes fixed tables, allocator overhead, input
    /// bytes and pictures retained only by the caller.
    #[must_use]
    pub fn new(most: u64) -> Self {
        Self {
            headers: Headers::new(),
            slots: [const { None }; 8],
            contexts: [INITIAL; 4],
            most,
        }
    }

    /// Stream state through the last successful call to [`Self::decode`].
    #[must_use]
    pub const fn headers(&self) -> &Headers {
        &self.headers
    }

    /// Decode one frame from [`Frames`](crate::Frames). Returns `None` for a hidden
    /// picture. Redisplay returns the original picture without copying its samples.
    ///
    /// # Errors
    ///
    /// On malformed data, unsupported inter prediction, a missing reference, exhaustion of
    /// the storage budget or allocation failure. The frame can be retried on any error.
    /// After skipping a broken frame, start a fresh decoder at the next keyframe.
    pub fn decode(&mut self, bytes: &[u8]) -> Result<Option<Shown>, Error> {
        let mut headers = self.headers.clone();
        let frame = match headers.read(bytes)? {
            Header::Again { slot, image } => {
                let picture = self.slots[usize::from(slot)]
                    .clone()
                    .ok_or(Error::NoReference)?;
                return Ok(Some(Shown { picture, image }));
            }
            Header::New(frame) => frame,
        };
        if matches!(frame.kind, FrameKind::Inter(_)) {
            return Err(Error::Unsupported("inter prediction"));
        }

        // Keep all changes local until even the last tile has been checked.
        let reset = frame.reset_mask();
        let index = usize::from(frame.context());
        let prior = if reset & (1 << index) != 0 {
            &INITIAL
        } else {
            &self.contexts[index]
        };
        let mut current = prior.clone();
        let coding = current.read(&frame)?;
        let mut observed = Observed::default();
        let mut budget = Budget::new(self.most, &self.slots)?;
        let picture = if frame.image.format.luma_bits == 8 {
            reconstruct::<u8>(&frame, coding, &current, &mut observed, &mut budget)?
        } else {
            reconstruct::<u16>(&frame, coding, &current, &mut observed, &mut budget)?
        };
        if frame.saves_context && frame.is_adaptive {
            observed.adapt(prior, &mut current);
        }

        // A reset applies even when this frame does not save its final probabilities.
        for (i, context) in self.contexts.iter_mut().enumerate() {
            if reset & (1 << i) != 0 {
                *context = INITIAL;
            }
        }
        if frame.saves_context {
            self.contexts[index] = current;
        }
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if frame.refreshes & (1 << i) != 0 {
                *slot = Some(picture.clone());
            }
        }
        self.headers = headers;
        Ok(frame.is_shown.then_some(Shown {
            picture,
            image: frame.image,
        }))
    }
}

fn reconstruct<S: Sample>(
    frame: &Frame<'_>,
    coding: Coding,
    probabilities: &Probabilities,
    observed: &mut Observed,
    budget: &mut Budget,
) -> Result<Picture, Error> {
    let format = frame.image.format;
    let bytes = storage(format);
    budget.charge(bytes)?;
    let mut grid = Grid::new(frame, budget)?;
    let columns = 2 * grid.stride;
    let above = [
        budget.buffer(columns)?,
        budget.buffer(columns)?,
        budget.buffer(columns)?,
    ];
    let hidden = Edges {
        right: format.width.next_multiple_of(64) - format.width,
        bottom: format.height.next_multiple_of(64) - format.height,
        ..Edges::default()
    };
    let mut output = Samples::<S>::new(format, hidden, bytes).map_err(|_| Error::Memory)?;
    Blocks {
        header: frame,
        coding,
        probabilities,
        observed,
        output: &mut output,
        grid: &mut grid,
        scales: Scales::new(format.luma_bits, frame.quantizer, &frame.segmentation),
        above,
        left: [[0; 16]; 3],
        start: 0,
    }
    .read()?;
    crate::filter::apply(frame, &grid, &mut output);
    Ok(output.into())
}

/// Sample buffers are padded to whole superblocks. VP9 dimensions are at most 65536.
fn storage(format: Format) -> u64 {
    let samples = u64::from(format.width.next_multiple_of(64))
        * u64::from(format.height.next_multiple_of(64));
    let (sx, sy) = format.layout.step(1);
    (samples + 2 * samples / u64::from(sx * sy)) * u64::from(format.luma_bits.div_ceil(8))
}

fn same(a: &Picture, b: &Picture) -> bool {
    match (a, b) {
        (Picture::Eight(a), Picture::Eight(b)) => Arc::ptr_eq(a, b),
        (Picture::Sixteen(a), Picture::Sixteen(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

/// Space left while the old and new frames are both live.
pub(super) struct Budget {
    /// The original limit, for diagnostics.
    most: u64,

    /// Not yet allocated.
    left: u64,
}

impl Budget {
    fn new(most: u64, slots: &[Option<Picture>; 8]) -> Result<Self, Error> {
        let mut result = Self { most, left: most };
        for (i, slot) in slots.iter().enumerate() {
            if let Some(picture) = slot
                && !slots[..i]
                    .iter()
                    .flatten()
                    .any(|prior| same(prior, picture))
            {
                result.charge(storage(*picture.format()))?;
            }
        }
        Ok(result)
    }

    fn charge(&mut self, bytes: u64) -> Result<(), Error> {
        self.left = self
            .left
            .checked_sub(bytes)
            .ok_or(Error::Limit(self.most))?;
        Ok(())
    }

    pub(super) fn buffer<T: Clone + Default>(&mut self, count: usize) -> Result<Vec<T>, Error> {
        self.charge((size_of::<T>() as u64) * count as u64)?;
        let mut data = Vec::new();
        data.try_reserve_exact(count).map_err(|_| Error::Memory)?;
        data.resize(count, T::default());
        Ok(data)
    }
}
