//! One plane of a frame, or the part of it that is shown.

/// Samples in rows.
#[derive(Clone, Copy, Debug)]
pub struct Plane<'a, S> {
    /// From the first sample of the first row on, up to the end of the last one or further.
    samples: &'a [S],

    /// How far apart rows are. At least as many as `width`, and never 0.
    stride: usize,

    /// How many samples a row has.
    width: usize,

    /// How many rows there are.
    height: usize,
}

/// Samples in rows, to be changed.
#[derive(Debug)]
pub struct PlaneMut<'a, S> {
    /// All of them, one row after the other.
    samples: &'a mut [S],

    /// How many samples a row has. Never 0.
    width: usize,
}

impl<'a, S> Plane<'a, S> {
    /// A plane without samples.
    pub(crate) const EMPTY: Self = Self {
        samples: &[],
        stride: 1,
        width: 0,
        height: 0,
    };

    /// `samples` has `height` rows that are `stride` apart, which is not 0. The last one may end after `width` samples.
    pub(crate) const fn new(samples: &'a [S], stride: usize, width: usize, height: usize) -> Self {
        Self {
            samples,
            stride,
            width,
            height,
        }
    }

    /// How many samples a row has.
    #[must_use]
    pub const fn width(&self) -> usize {
        self.width
    }

    /// How many rows there are.
    #[must_use]
    pub const fn height(&self) -> usize {
        self.height
    }

    /// The samples of each row, from the top on.
    pub fn rows(&self) -> impl ExactSizeIterator<Item = &'a [S]> + use<'a, S> {
        let width = self.width;
        let rows = self.samples.chunks(self.stride).take(self.height);
        rows.map(move |row| &row[..width])
    }

    /// The samples of one row, counted from 0. Empty if there is no such row.
    #[must_use]
    pub fn row(&self, index: usize) -> &'a [S] {
        let row = self
            .samples
            .chunks(self.stride)
            .take(self.height)
            .nth(index);
        row.map_or(&[], |row| &row[..self.width])
    }

    /// The first sample, and all that are stored from there on. The same place in the next row is [`Plane::stride`]
    /// further. There can be samples between two rows that are not shown.
    #[must_use]
    pub const fn samples(&self) -> &'a [S] {
        self.samples
    }

    /// How far a sample is from the one below it in [`Plane::samples`].
    #[must_use]
    pub const fn stride(&self) -> usize {
        self.stride
    }
}

impl<'a, S> PlaneMut<'a, S> {
    /// A plane without samples.
    pub(crate) const fn empty() -> Self {
        Self {
            samples: &mut [],
            width: 1,
        }
    }

    /// `samples` has whole rows of `width`, which is not 0.
    pub(crate) const fn new(samples: &'a mut [S], width: usize) -> Self {
        Self { samples, width }
    }

    /// The samples of each row, from the top on. To keep them longer than this, use [`PlaneMut::into_samples`].
    pub fn rows_mut(&mut self) -> impl ExactSizeIterator<Item = &mut [S]> {
        self.samples.chunks_exact_mut(self.width)
    }

    /// All samples, one row after the other. As everything that is stored belongs to it, the same place in the next row
    /// is [`PlaneMut::stride`] further.
    #[must_use]
    pub const fn into_samples(self) -> &'a mut [S] {
        self.samples
    }

    /// How far a sample is from the one below it, which is how many a row has.
    #[must_use]
    pub const fn stride(&self) -> usize {
        self.width
    }
}
