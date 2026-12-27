//! Saturating totals and conservative coverage bounds. An unavailable
//! counter is distinct from a measured zero.

/// Sum across CPUs or disjoint events. A saturated total must never wrap
/// into a deceptively small number.
pub fn total(values: impl IntoIterator<Item = u64>) -> u64 {
    values.into_iter().fold(0, u64::saturating_add)
}

/// A return probe can miss an event before the program even runs.
/// Both counters are necessary to bound the loss.
#[must_use]
pub fn probe(recursion: Option<u64>, no_instance: Option<u64>) -> Option<u64> {
    Some(recursion?.saturating_add(no_instance?))
}

/// Upper bound on events missed by every redundant program observing the
/// same event stream. Unmeasured programs cannot improve this bound.
pub fn missed_by_all(bounds: impl IntoIterator<Item = Option<u64>>) -> Option<u64> {
    bounds.into_iter().flatten().min()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_is_not_zero() {
        assert_eq!(missed_by_all([None, None]), None);
        assert_eq!(missed_by_all([Some(13), probe(Some(0), None)]), Some(13));
        assert_eq!(missed_by_all([Some(13), probe(Some(0), Some(0))]), Some(0));
        assert_eq!(missed_by_all([Some(13), probe(Some(4), Some(3))]), Some(7));
        assert_eq!(missed_by_all([Some(7), probe(Some(4), Some(7))]), Some(7));
        assert_eq!(probe(None, Some(2)), None);
    }

    #[test]
    fn sums_never_wrap() {
        assert_eq!(total([]), 0);
        assert_eq!(total([2, 3, 4]), 9);
        assert_eq!(total([u64::MAX, 1]), u64::MAX);
        assert_eq!(probe(Some(u64::MAX), Some(1)), Some(u64::MAX));
    }
}
