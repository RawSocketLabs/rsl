//! The samples of a picture while it is decoded.

use media_picture::Sample;

/// A type of samples that pictures are decoded to.
pub(crate) trait Pixel: Sample {
    /// The sample with this value, which is not negative and fits.
    fn of(value: i32) -> Self;

    /// Its value.
    fn value(self) -> i32 {
        let value: u16 = self.into();
        value.into()
    }
}

impl Pixel for u8 {
    fn of(value: i32) -> Self {
        value.to_le_bytes()[0]
    }
}

impl Pixel for u16 {
    fn of(value: i32) -> Self {
        let [low, high, ..] = value.to_le_bytes();
        Self::from_le_bytes([low, high])
    }
}

/// A rectangle of samples that is predicted and corrected at once.
pub(super) struct Area<'a, S> {
    /// The samples of the plane from the first one of the rectangle on.
    pub(super) samples: &'a mut [S],

    /// How far a sample is from the one below it.
    pub(super) stride: usize,

    pub(super) width: usize,

    pub(super) height: usize,

    /// How many bits a sample has.
    pub(super) bits: u32,
}

impl<S: Pixel> Area<'_, S> {
    /// The samples of each row, from the top on.
    pub(super) fn rows(&mut self) -> impl Iterator<Item = &mut [S]> {
        let width = self.width;
        let rows = self.samples.chunks_mut(self.stride).take(self.height);
        rows.map(move |row| &mut row[..width])
    }

    /// The largest value that a sample can have.
    pub(super) const fn most(&self) -> i32 {
        (1 << self.bits) - 1
    }
}
