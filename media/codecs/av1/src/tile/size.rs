//! The sizes that blocks and transforms can have.

use media_picture::Layout;

/// The size of a block, across and down in samples of brightness (`MiSize`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BlockSize {
    B4x4,
    B4x8,
    B8x4,
    B8x8,
    B8x16,
    B16x8,
    B16x16,
    B16x32,
    B32x16,
    B32x32,
    B32x64,
    B64x32,
    B64x64,
    B64x128,
    B128x64,
    B128x128,
    B4x16,
    B16x4,
    B8x32,
    B32x8,
    B16x64,
    B64x16,
}

/// The size of a transform, across and down in samples (`TxSize`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TransformSize {
    T4x4,
    T8x8,
    T16x16,
    T32x32,
    T64x64,
    T4x8,
    T8x4,
    T8x16,
    T16x8,
    T16x32,
    T32x16,
    T32x64,
    T64x32,
    T4x16,
    T16x4,
    T8x32,
    T32x8,
    T16x64,
    T64x16,
}

/// The blocks of each size, by the logarithms of [`BlockSize::logs`].
const BLOCKS: [[Option<BlockSize>; 6]; 6] = {
    let mut all = [[None; 6]; 6];
    let mut at = 0;
    while at < BlockSize::ALL.len() {
        let (across, down) = BlockSize::LOGS[at];
        all[across as usize][down as usize] = Some(BlockSize::ALL[at]);
        at += 1;
    }
    all
};

/// The transforms of each size, by the logarithms of [`TransformSize::logs`].
const TRANSFORMS: [[Option<TransformSize>; 5]; 5] = {
    let mut all = [[None; 5]; 5];
    let mut at = 0;
    while at < TransformSize::ALL.len() {
        let (across, down) = TransformSize::LOGS[at];
        all[across as usize][down as usize] = Some(TransformSize::ALL[at]);
        at += 1;
    }
    all
};

impl BlockSize {
    /// Group by the shorter side, up to 32 samples (`Size_Group`).
    pub(super) fn group(self) -> usize {
        let (width, height) = self.logs();
        usize::from(width.min(height).min(3))
    }

    /// All of them in the order of the standard.
    pub(super) const ALL: [Self; 22] = [
        Self::B4x4,
        Self::B4x8,
        Self::B8x4,
        Self::B8x8,
        Self::B8x16,
        Self::B16x8,
        Self::B16x16,
        Self::B16x32,
        Self::B32x16,
        Self::B32x32,
        Self::B32x64,
        Self::B64x32,
        Self::B64x64,
        Self::B64x128,
        Self::B128x64,
        Self::B128x128,
        Self::B4x16,
        Self::B16x4,
        Self::B8x32,
        Self::B32x8,
        Self::B16x64,
        Self::B64x16,
    ];

    /// The logarithms of each, in the same order.
    const LOGS: [(u8, u8); 22] = [
        (0, 0),
        (0, 1),
        (1, 0),
        (1, 1),
        (1, 2),
        (2, 1),
        (2, 2),
        (2, 3),
        (3, 2),
        (3, 3),
        (3, 4),
        (4, 3),
        (4, 4),
        (4, 5),
        (5, 4),
        (5, 5),
        (0, 2),
        (2, 0),
        (1, 3),
        (3, 1),
        (2, 4),
        (4, 2),
    ];

    /// How many units of 4 samples it has across and down, each as a power of 2.
    pub(super) const fn logs(self) -> (u8, u8) {
        Self::LOGS[self as usize]
    }

    /// The block with these logarithms, if there is one.
    fn of(across: u8, down: u8) -> Option<Self> {
        *BLOCKS.get(usize::from(across))?.get(usize::from(down))?
    }

    /// How many units of 4 samples it has across and down.
    pub(super) const fn units(self) -> (u32, u32) {
        let (across, down) = self.logs();
        (1 << across, 1 << down)
    }

    /// The length of its longer side, as a power of 2 like [`logs`](Self::logs).
    pub(super) fn longest(self) -> u8 {
        let (across, down) = self.logs();
        across.max(down)
    }

    /// How large it is in a plane, if there is such a size (`get_plane_residual_size`).
    pub(super) fn in_plane(self, layout: Layout, plane: usize) -> Option<Self> {
        let (across, down) = self.logs();
        let (x, y) = halvings(layout, plane);
        // With 4:2:2, nothing may become even higher than it is, although some such sizes exist.
        let is_too_high = x > y && down > across;
        let size = Self::of(across.saturating_sub(x), down.saturating_sub(y));
        size.filter(|_| !is_too_high)
    }

    /// The square with half of its width and height.
    pub(super) fn quarter(self) -> Self {
        let side = self.longest().saturating_sub(1);
        Self::of(side, side).unwrap_or(Self::B4x4)
    }

    /// Its half that is as wide and half as high, or its quarter if `cut` is 2.
    pub(super) fn cut_down(self, cut: u8) -> Option<Self> {
        let (across, down) = self.logs();
        Self::of(across, down.checked_sub(cut)?)
    }

    /// Its half that is half as wide and as high, or its quarter if `cut` is 2.
    pub(super) fn cut_across(self, cut: u8) -> Option<Self> {
        let (across, down) = self.logs();
        Self::of(across.checked_sub(cut)?, down)
    }

    /// The largest transform that fits (`Max_Tx_Size_Rect`).
    pub(super) fn transform(self) -> TransformSize {
        let (across, down) = self.logs();
        TransformSize::of(across.min(4), down.min(4)).unwrap_or(TransformSize::T4x4)
    }
}

impl TransformSize {
    /// All of them in the order of the standard.
    pub(super) const ALL: [Self; 19] = [
        Self::T4x4,
        Self::T8x8,
        Self::T16x16,
        Self::T32x32,
        Self::T64x64,
        Self::T4x8,
        Self::T8x4,
        Self::T8x16,
        Self::T16x8,
        Self::T16x32,
        Self::T32x16,
        Self::T32x64,
        Self::T64x32,
        Self::T4x16,
        Self::T16x4,
        Self::T8x32,
        Self::T32x8,
        Self::T16x64,
        Self::T64x16,
    ];

    /// The logarithms of each, in the same order.
    const LOGS: [(u8, u8); 19] = [
        (0, 0),
        (1, 1),
        (2, 2),
        (3, 3),
        (4, 4),
        (0, 1),
        (1, 0),
        (1, 2),
        (2, 1),
        (2, 3),
        (3, 2),
        (3, 4),
        (4, 3),
        (0, 2),
        (2, 0),
        (1, 3),
        (3, 1),
        (2, 4),
        (4, 2),
    ];

    /// How many units of 4 samples it has across and down, each as a power of 2.
    pub(super) const fn logs(self) -> (u8, u8) {
        Self::LOGS[self as usize]
    }

    /// The transform with these logarithms, if there is one.
    fn of(across: u8, down: u8) -> Option<Self> {
        *TRANSFORMS
            .get(usize::from(across))?
            .get(usize::from(down))?
    }

    /// How many units of 4 samples it has across and down.
    pub(super) const fn units(self) -> (u32, u32) {
        let (across, down) = self.logs();
        (1 << across, 1 << down)
    }

    /// The transform that is as large as it, but has no side of 64 samples. Only so many values of one are in a stream.
    pub(super) fn coded(self) -> Self {
        let (across, down) = self.logs();
        Self::of(across.min(3), down.min(3)).unwrap_or(self)
    }

    /// The next smaller one (`Split_Tx_Size`): a quarter of a square, or half of any other.
    pub(super) fn split(self) -> Self {
        let (across, down) = self.logs();
        let longest = across.max(down).saturating_sub(1);
        Self::of(across.min(longest), down.min(longest)).unwrap_or(self)
    }

    /// The length of its shorter side, as a power of 2 like [`logs`](Self::logs) (`Tx_Size_Sqr`).
    pub(super) fn shortest(self) -> u8 {
        let (across, down) = self.logs();
        across.min(down)
    }

    /// The length of its longer side, as a power of 2 like [`logs`](Self::logs) (`Tx_Size_Sqr_Up`).
    pub(super) fn longest(self) -> u8 {
        let (across, down) = self.logs();
        across.max(down)
    }
}

/// How often the width and the height of a plane are halved (`subsampling_x` and `subsampling_y`).
pub(super) fn halvings(layout: Layout, plane: usize) -> (u8, u8) {
    let (across, down) = layout.step(plane);
    (u8::from(across > 1), u8::from(down > 1))
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use media_picture::Layout;

    use super::{BlockSize, TransformSize};

    #[test]
    fn color_planes_of_422_have_no_blocks_that_are_higher_than_wide() {
        let invalid: Vec<_> = BlockSize::ALL
            .into_iter()
            .filter(|size| size.in_plane(Layout::Yuv422, 1).is_none())
            .collect();
        assert_eq!(
            invalid,
            [
                BlockSize::B4x8,
                BlockSize::B8x16,
                BlockSize::B16x32,
                BlockSize::B32x64,
                BlockSize::B64x128,
                BlockSize::B4x16,
                BlockSize::B8x32,
                BlockSize::B16x64,
            ]
        );
    }

    #[test]
    fn transforms_are_split_along_their_longer_side() {
        let split = |size: TransformSize| size.split();
        assert_eq!(split(TransformSize::T64x64), TransformSize::T32x32);
        assert_eq!(split(TransformSize::T16x64), TransformSize::T16x32);
        assert_eq!(split(TransformSize::T32x16), TransformSize::T16x16);
        assert_eq!(split(TransformSize::T4x4), TransformSize::T4x4);
    }
}
