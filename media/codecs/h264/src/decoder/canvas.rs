//! The samples of a plane while its picture is decoded.

use alloc::sync::Arc;
use core::ops::{Add, Mul, Shr, Sub};

use media_picture::{Frame, Picture, Sample};

/// A type of samples that pictures are decoded to.
pub(crate) trait Pixel: Sample {
    /// What the edges between blocks are smoothed with, and what lies between samples is found with. The smaller it is, the more samples go into a register.
    type Wide: Wide;

    /// Its value to smooth with.
    fn wide(self) -> Self::Wide;

    /// The sample with such a value.
    fn of_wide(value: Self::Wide) -> Self;

    /// The sample with this value, which is not negative and fits.
    fn of(value: i32) -> Self;

    /// The frame of a picture, if its samples are of this type.
    fn frame(picture: &Picture) -> Option<&Arc<Frame<Self>>>;

    /// Its value.
    fn value(self) -> i32 {
        let value: u16 = self.into();
        value.into()
    }
}

/// Holds 64 times the largest sample, and negative numbers.
pub(crate) trait Wide:
    Copy
    + Default
    + Ord
    + From<i16>
    + Into<i32>
    + Add<Output = Self>
    + Sub<Output = Self>
    + Mul<Output = Self>
    + Shr<u32, Output = Self>
{
}

impl Wide for i16 {}

impl Wide for i32 {}

impl Pixel for u8 {
    type Wide = i16;

    fn wide(self) -> i16 {
        self.into()
    }

    fn of_wide(value: i16) -> Self {
        value.to_le_bytes()[0]
    }

    fn of(value: i32) -> Self {
        value.to_le_bytes()[0]
    }

    fn frame(picture: &Picture) -> Option<&Arc<Frame<Self>>> {
        match picture {
            Picture::Eight(frame) => Some(frame),
            Picture::Sixteen(_) => None,
        }
    }
}

impl Pixel for u16 {
    type Wide = i32;

    fn wide(self) -> i32 {
        self.into()
    }

    fn of_wide(value: i32) -> Self {
        Self::of(value)
    }

    fn of(value: i32) -> Self {
        let [low, high, ..] = value.to_le_bytes();
        Self::from_le_bytes([low, high])
    }

    fn frame(picture: &Picture) -> Option<&Arc<Frame<Self>>> {
        match picture {
            Picture::Eight(_) => None,
            Picture::Sixteen(frame) => Some(frame),
        }
    }
}

/// The samples of a plane while its picture is decoded.
pub(crate) struct Canvas<'a, S> {
    /// One row after the other.
    pub(crate) samples: &'a mut [S],

    /// How many a row has.
    pub(crate) stride: usize,

    /// The largest value of one.
    pub(crate) most: i32,
}

impl<S: Pixel> Canvas<'_, S> {
    /// Fills a rectangle whose first sample is `at`.
    pub(crate) fn fill(&mut self, at: usize, width: usize, height: usize, value: i32) {
        for row in self.samples[at..].chunks_mut(self.stride).take(height) {
            row[..width].fill(S::of(value));
        }
    }

    /// Adds what the prediction was off by to a square of N by N samples, one row after the other in `all`.
    pub(crate) fn add<const N: usize>(&mut self, at: usize, all: &[i32]) {
        let rows = self.samples[at..].chunks_mut(self.stride);
        for (row, more) in rows.zip(all.as_chunks::<N>().0) {
            let Some(row) = row.first_chunk_mut::<N>() else {
                return;
            };
            for (sample, more) in row.iter_mut().zip(more) {
                *sample = S::of((sample.value() + more).clamp(0, self.most));
            }
        }
    }
}
