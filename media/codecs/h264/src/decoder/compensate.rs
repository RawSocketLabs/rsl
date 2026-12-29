//! Takes blocks from other pictures, also from between their samples (section 8.4.2).

use core::ops::Shr;

use media_picture::Plane;

use crate::decoder::canvas::{Pixel, Wide};

/// The samples of a block, which has the first ones of the first rows.
pub(crate) type Taken<S> = [[S; 16]; 16];

/// The rows of a plane, or every second one if it is that of a field.
pub(crate) struct Rows<'a, S> {
    samples: &'a [S],

    stride: usize,

    width: usize,

    height: usize,
}

/// The part of a plane that a block comes from, with as much around it as is needed to find what is between samples.
pub(crate) struct Area<'a, S> {
    samples: &'a [S],

    stride: usize,

    /// The largest value of a sample.
    most: S,
}

/// Room for an area that is not all in the plane.
pub(crate) type Room<S> = [[S; 21]; 21];

/// How the samples of a block change that comes from another picture (section 8.4.2.3).
#[derive(Clone, Copy)]
pub(crate) struct Weighting {
    /// Is `2^shift` if they are to be the same.
    pub(crate) factor: i32,

    pub(crate) offset: i32,

    pub(crate) shift: u32,
}

/// How the samples of two blocks become one block (section 8.4.2.3).
#[derive(Clone, Copy)]
pub(crate) struct Mixing {
    /// Both are `2^shift` if the samples are to be the mean.
    pub(crate) factors: [i32; 2],

    pub(crate) offset: i32,

    pub(crate) shift: u32,
}

/// How many samples before and after a block are needed.
#[derive(Clone, Copy)]
pub(crate) struct Margin {
    before: u8,
    after: u8,
}

impl Margin {
    /// For luma.
    pub(crate) const SIX: Self = Self {
        before: 2,
        after: 3,
    };

    /// For color with fewer samples.
    pub(crate) const TWO: Self = Self {
        before: 0,
        after: 1,
    };
}

impl<'a, S: Pixel> Rows<'a, S> {
    /// Those of a plane, or of one of its fields: 0 for the top one and 1 for the bottom one.
    pub(crate) fn new(plane: &Plane<'a, S>, field: Option<usize>) -> Self {
        let (samples, stride) = (plane.samples(), plane.stride());
        let (first, step) = field.map_or((0, 1), |field| (field, 2));
        Self {
            samples: samples.get(first * stride..).unwrap_or_default(),
            stride: step * stride,
            width: plane.width(),
            height: plane.height() / step,
        }
    }
}

impl<'a, S: Pixel> Area<'a, S> {
    /// The part of `plane` for a block of `size`, whose first sample is in the column and row `at`. That can be outside,
    /// where the samples are the same as the nearest one inside. `most` is the largest value of a sample.
    pub(crate) fn new(
        plane: &Rows<'a, S>,
        at: [i32; 2],
        size: [usize; 2],
        margin: Margin,
        most: S,
        room: &'a mut Room<S>,
    ) -> Self {
        let more = usize::from(margin.before + margin.after);
        let [left, top] = at.map(|at| at - i32::from(margin.before));
        let [width, height] = size.map(|size| size + more);
        let inside = |start: i32, size: usize, all: usize| {
            usize::try_from(start)
                .ok()
                .filter(|start| start + size <= all)
        };
        let (samples, stride) = (plane.samples, plane.stride);
        if let (Some(left), Some(top)) = (
            inside(left, width, plane.width),
            inside(top, height, plane.height),
        ) {
            return Self {
                samples: &samples[top * stride + left..],
                stride,
                most,
            };
        }
        let nearest = |start: i32, all: usize| {
            move |index: usize| {
                let index = i32::try_from(index).unwrap_or(0);
                usize::try_from(start + index).unwrap_or(0).min(all - 1)
            }
        };
        let column = nearest(left, plane.width);
        let row = nearest(top, plane.height);
        for (index, out) in room.iter_mut().take(height).enumerate() {
            let row = &samples[row(index) * stride..][..plane.width];
            for (index, out) in out.iter_mut().take(width).enumerate() {
                *out = row[column(index)];
            }
        }
        Self {
            samples: room.as_flattened(),
            stride: room[0].len(),
            most,
        }
    }

    /// The rows from number `first` on.
    fn rows(&self, first: usize) -> impl Iterator<Item = &'a [S]> + use<'a, S> {
        self.samples[first * self.stride..].chunks(self.stride)
    }

    /// Takes a block of luma that is so many quarters of a sample further to the right and down (section 8.4.2.2.1).
    pub(crate) fn luma(&self, out: &mut Taken<S>, [width, height]: [usize; 2], further: [u8; 2]) {
        let out = &mut out[..height];
        match width {
            16 => self.luma_of::<16>(out, further),
            8 => self.luma_of::<8>(out, further),
            _ => self.luma_of::<4>(out, further),
        }
    }

    /// Such a block that is WIDTH samples wide.
    fn luma_of<const WIDTH: usize>(&self, out: &mut [[S; 16]], [x, y]: [u8; 2]) {
        // What is a quarter away from a sample, or from what is halfway, is the mean of that and what is halfway on the
        // other side. So those at three quarters need the next column or row.
        let (right, down) = (usize::from(x == 3), usize::from(y == 3));
        let mut other = [[S::of(0); 16]; 16];
        let other = &mut other[..out.len()];
        match (x, y) {
            (0, 0) => return self.whole::<WIDTH>(out, 0, 0),
            (2, 0) => return self.across::<WIDTH>(out, 0),
            (0, 2) => return self.down::<WIDTH>(out, 0),
            (2, 2) => return self.middle::<WIDTH>(out),
            (_, 0) => {
                self.across::<WIDTH>(out, 0);
                self.whole::<WIDTH>(other, right, 0);
            }
            (0, _) => {
                self.down::<WIDTH>(out, 0);
                self.whole::<WIDTH>(other, 0, down);
            }
            (2, _) => {
                self.middle::<WIDTH>(out);
                self.across::<WIDTH>(other, down);
            }
            (_, 2) => {
                self.middle::<WIDTH>(out);
                self.down::<WIDTH>(other, right);
            }
            _ => {
                self.across::<WIDTH>(out, down);
                self.down::<WIDTH>(other, right);
            }
        }
        for (out, other) in out.iter_mut().zip(other) {
            for (out, other) in out[..WIDTH].iter_mut().zip(&other[..WIDTH]) {
                let sum = out.wide() + other.wide() + S::Wide::from(1);
                *out = S::of_wide(sum.shr(1));
            }
        }
    }

    /// The samples as they are, `right` columns and `down` rows further.
    fn whole<const WIDTH: usize>(&self, out: &mut [[S; 16]], right: usize, down: usize) {
        for (out, row) in out.iter_mut().zip(self.rows(2 + down)) {
            out[..WIDTH].copy_from_slice(&row[2 + right..][..WIDTH]);
        }
    }

    /// What is halfway to the next column, `down` rows further.
    fn across<const WIDTH: usize>(&self, out: &mut [[S; 16]], down: usize) {
        for (out, row) in out.iter_mut().zip(self.rows(2 + down)) {
            let row = &row[..WIDTH + 5];
            for (x, out) in out[..WIDTH].iter_mut().enumerate() {
                let near = [
                    row[x],
                    row[x + 1],
                    row[x + 2],
                    row[x + 3],
                    row[x + 4],
                    row[x + 5],
                ];
                *out = self.rounded(halfway(near.map(S::wide)));
            }
        }
    }

    /// What is halfway to the next row, `right` columns further.
    fn down<const WIDTH: usize>(&self, out: &mut [[S; 16]], right: usize) {
        for (y, out) in out.iter_mut().enumerate() {
            let row = |down: usize| &self.samples[(y + down) * self.stride + 2 + right..][..WIDTH];
            let rows = [row(0), row(1), row(2), row(3), row(4), row(5)];
            for (x, out) in out[..WIDTH].iter_mut().enumerate() {
                let near = rows.map(|row| row[x]);
                *out = self.rounded(halfway(near.map(S::wide)));
            }
        }
    }

    /// What is halfway to both. Nothing is rounded before the end.
    fn middle<const WIDTH: usize>(&self, out: &mut [[S; 16]]) {
        let mut all = [[S::Wide::default(); 16]; 21];
        for (all, row) in all.iter_mut().zip(self.rows(0)).take(out.len() + 5) {
            let row = &row[..WIDTH + 5];
            for (x, all) in all[..WIDTH].iter_mut().enumerate() {
                let near = [
                    row[x],
                    row[x + 1],
                    row[x + 2],
                    row[x + 3],
                    row[x + 4],
                    row[x + 5],
                ];
                *all = halfway(near.map(S::wide));
            }
        }
        let most = self.most.value();
        for (out, rows) in out.iter_mut().zip(all.windows(6)) {
            for (x, out) in out[..WIDTH].iter_mut().enumerate() {
                let near: [i32; 6] = [
                    rows[0][x].into(),
                    rows[1][x].into(),
                    rows[2][x].into(),
                    rows[3][x].into(),
                    rows[4][x].into(),
                    rows[5][x].into(),
                ];
                let sum = (halfway(near) + 512).shr(10_u32);
                *out = S::of(sum.clamp(0, most));
            }
        }
    }

    /// The sample for 32 times its value, or the nearest one that there is.
    fn rounded(&self, sum: S::Wide) -> S {
        let value = (sum + S::Wide::from(16)).shr(5);
        S::of_wide(value.max(S::Wide::default()).min(self.most.wide()))
    }

    /// Takes a block of color that is so many eighths of a sample further to the right and down, for planes with fewer
    /// samples than luma (section 8.4.2.2.2).
    pub(crate) fn color(&self, out: &mut Taken<S>, [width, height]: [usize; 2], further: [u8; 2]) {
        let out = &mut out[..height];
        match width {
            8 => self.color_of::<8>(out, further),
            4 => self.color_of::<4>(out, further),
            _ => self.color_of::<2>(out, further),
        }
    }

    /// Such a block that is WIDTH samples wide.
    fn color_of<const WIDTH: usize>(&self, out: &mut [[S; 16]], [x, y]: [u8; 2]) {
        let [x, y] = [x, y].map(i16::from);
        let above = [(8 - x) * (8 - y), x * (8 - y)].map(S::Wide::from);
        let below = [(8 - x) * y, x * y].map(S::Wide::from);
        for (out, (row, next)) in out.iter_mut().zip(self.rows(0).zip(self.rows(1))) {
            let (row, next) = (&row[..=WIDTH], &next[..=WIDTH]);
            for (x, out) in out[..WIDTH].iter_mut().enumerate() {
                let sum = above[0] * row[x].wide()
                    + above[1] * row[x + 1].wide()
                    + below[0] * next[x].wide()
                    + below[1] * next[x + 1].wide();
                *out = S::of_wide((sum + S::Wide::from(32)).shr(6));
            }
        }
    }
}

/// 32 times what is halfway between the third and the fourth of six samples in a row.
fn halfway<W: Wide>(near: [W; 6]) -> W {
    near[0] + near[5] - W::from(5) * (near[1] + near[4]) + W::from(20) * (near[2] + near[3])
}

impl Mixing {
    /// Both count the same.
    pub(crate) const EVEN: Self = Self {
        factors: [1; 2],
        offset: 0,
        shift: 0,
    };

    /// Puts the samples of `other` into those of a block, up to `most`.
    pub(crate) fn apply<S: Pixel>(
        self,
        all: &mut Taken<S>,
        other: &Taken<S>,
        [width, height]: [usize; 2],
        most: S,
    ) {
        let [factor, other_factor] = self.factors;
        let is_even = self.factors == [1 << self.shift; 2] && self.offset == 0;
        let most = most.value();
        let half = 1 << self.shift;
        for (row, other) in all[..height].iter_mut().zip(other) {
            let both = row[..width].iter_mut().zip(&other[..width]);
            if is_even {
                for (sample, other) in both {
                    let sum = sample.wide() + other.wide() + S::Wide::from(1);
                    *sample = S::of_wide(sum.shr(1));
                }
            } else {
                for (sample, other) in both {
                    let sum = sample.value() * factor + other.value() * other_factor + half;
                    let value = sum.shr(self.shift + 1) + self.offset;
                    *sample = S::of(value.clamp(0, most));
                }
            }
        }
    }
}

impl Weighting {
    /// Whether it changes anything.
    pub(crate) const fn is_some(self) -> bool {
        self.factor != 1 << self.shift || self.offset != 0
    }

    /// Changes the samples of a block, up to `most`.
    pub(crate) fn apply<S: Pixel>(self, all: &mut Taken<S>, [width, height]: [usize; 2], most: S) {
        let most = most.value();
        let half = (1 << self.shift) / 2;
        for row in &mut all[..height] {
            for sample in &mut row[..width] {
                let value = (sample.value() * self.factor + half).shr(self.shift) + self.offset;
                *sample = S::of(value.clamp(0, most));
            }
        }
    }
}
