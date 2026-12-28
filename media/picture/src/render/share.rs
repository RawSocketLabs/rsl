//! Which samples of a large picture make up which of a small one.

/// How much of a sample goes to the new ones. As there are not more of these, it falls into at most two of them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Share {
    /// The first new sample that it is part of.
    pub(crate) to: usize,

    /// Which part of that it is.
    pub(crate) first: f32,

    /// Which part of the one after that it is. 0 at the end.
    pub(crate) second: f32,

    /// Whether nothing else is part of the first.
    pub(crate) is_last: bool,
}

impl Share {
    /// For each of `old` samples, when there will be `new` ones. That is 1 or more, but not more than `old`.
    pub(crate) fn all(old: u32, new: u32) -> impl ExactSizeIterator<Item = Self> {
        let (whole, part) = (u64::from(old), u64::from(new));
        // In parts of samples that are so small that both kinds have a whole number of them.
        (0..old).map(move |index| {
            let start = u64::from(index) * part;
            let to = start / whole;
            let edge = (to + 1) * whole;
            let end = start + part;
            Self {
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "there is a sample for each"
                )]
                to: to as usize,
                first: ratio(end.min(edge) - start, whole),
                second: ratio(end.saturating_sub(edge), whole),
                is_last: end >= edge,
            }
        })
    }
}

/// One number divided by another.
#[expect(
    clippy::cast_precision_loss,
    reason = "a picture has far fewer samples in a row than would show"
)]
fn ratio(part: u64, whole: u64) -> f32 {
    part as f32 / whole as f32
}

/// Two samples of color that a place lies between.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Between {
    pub(crate) first: usize,
    pub(crate) second: usize,

    /// How far it is from the first to the second: 0 to 1.
    pub(crate) far: f32,
}

impl Between {
    /// Where a sample of brightness lies between those of color. There are `count` of them, one for each `step` of
    /// brightness, and the first one is `halves` half samples after the first of these.
    pub(crate) fn new(index: usize, halves: usize, step: usize, count: usize) -> Self {
        let last = count.saturating_sub(1);
        let Some(after) = (2 * index).checked_sub(halves) else {
            return Self {
                first: 0,
                second: 0,
                far: 0.0,
            };
        };
        Self {
            first: (after / (2 * step)).min(last),
            second: (after / (2 * step) + 1).min(last),
            far: ratio((after % (2 * step)) as u64, 2 * step as u64),
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;

    use super::{Between, Share};

    #[test]
    fn every_new_sample_is_whole() {
        for old in 1..40_u32 {
            for new in 1..=old {
                let mut sums = vec![0.0_f32; new as usize + 1];
                let mut ends = 0;
                for share in Share::all(old, new) {
                    assert_eq!(share.to, ends, "{old} to {new}");
                    sums[share.to] += share.first;
                    sums[share.to + 1] += share.second;
                    ends += usize::from(share.is_last);
                    assert!(share.second <= 0.0 || share.is_last);
                }
                assert_eq!(ends, new as usize);
                assert!(
                    sums[..ends].iter().all(|sum| (sum - 1.0).abs() < 1e-6),
                    "{old} to {new}"
                );
                assert!(sums[ends] <= 0.0);
            }
        }
    }

    #[test]
    fn five_samples_become_two() {
        let shares: Vec<_> = Share::all(5, 2)
            .map(|share| (share.to, share.first, share.second))
            .collect();
        assert_eq!(
            shares,
            [
                (0, 0.4, 0.0),
                (0, 0.4, 0.0),
                (0, 0.2, 0.2),
                (1, 0.4, 0.0),
                (1, 0.4, 0.0)
            ]
        );
    }

    #[test]
    fn color_lies_where_it_should() {
        let all = |halves, step, count| -> Vec<_> {
            (0..5)
                .map(|index| Between::new(index, halves, step, count))
                .map(|between| (between.first, between.second, between.far))
                .collect()
        };
        // On the first sample, between the first two, and on the second.
        assert_eq!(
            all(0, 2, 3),
            [
                (0, 1, 0.0),
                (0, 1, 0.5),
                (1, 2, 0.0),
                (1, 2, 0.5),
                (2, 2, 0.0)
            ]
        );
        assert_eq!(
            all(1, 2, 3),
            [
                (0, 0, 0.0),
                (0, 1, 0.25),
                (0, 1, 0.75),
                (1, 2, 0.25),
                (1, 2, 0.75)
            ]
        );
        assert_eq!(
            all(2, 2, 3),
            [
                (0, 0, 0.0),
                (0, 1, 0.0),
                (0, 1, 0.5),
                (1, 2, 0.0),
                (1, 2, 0.5)
            ]
        );
        assert_eq!(
            all(0, 1, 5),
            [
                (0, 1, 0.0),
                (1, 2, 0.0),
                (2, 3, 0.0),
                (3, 4, 0.0),
                (4, 4, 0.0)
            ]
        );
    }
}
