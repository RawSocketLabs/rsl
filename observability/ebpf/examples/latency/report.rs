//! Pair timestamps without I/O. Reject gaps rather than inventing latency.

use std::io;

/// Limit the sample allocation and bound the generated workload.
pub(super) const MAX_CALLS: usize = 1_000_000;

/// Two distinct event contracts for the same observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    /// Userspace joins two timestamp records.
    Edges,

    /// The program sends one elapsed time.
    Duration,
}

/// Exact order statistics for a bounded experiment.
#[derive(Debug)]
pub(super) struct Report {
    /// Data contract of the selected producer.
    format: Format,

    /// Entry timestamp waiting for its corresponding exit.
    start: Option<u64>,

    /// Completed pairs, in arrival order until finalization.
    elapsed: Vec<u64>,

    /// Expected number of completed calls.
    calls: usize,
}

/// Validated latency summary for a lossless stream.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Summary {
    /// Number of complete pairs.
    pub(super) count: usize,

    /// Median in nanoseconds, nearest rank.
    pub(super) p50: u64,

    /// 99th percentile in nanoseconds, nearest rank.
    pub(super) p99: u64,

    /// Slowest observed call.
    pub(super) max: u64,
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

impl Report {
    pub(super) fn new(calls: usize, format: Format) -> io::Result<Self> {
        if !(1..=MAX_CALLS).contains(&calls) {
            return Err(invalid("expected between 1 and 1000000 calls"));
        }
        Ok(Self {
            format,
            start: None,
            elapsed: Vec::with_capacity(calls),
            calls,
        })
    }

    pub(super) fn push(&mut self, payload: &[u8]) -> io::Result<()> {
        if self.format == Format::Duration {
            if self.elapsed.len() == self.calls {
                return Err(invalid("unexpected extra duration"));
            }
            let value = payload
                .try_into()
                .map_err(|_| invalid("incorrect duration width"))?;
            self.elapsed.push(u64::from_ne_bytes(value));
            return Ok(());
        }
        let bytes: &[u8; 16] = payload
            .try_into()
            .map_err(|_| invalid("incorrect event width"))?;
        let time = u64::from_ne_bytes(*bytes.first_chunk().expect("event timestamp"));
        let phase = u64::from_ne_bytes(*bytes.last_chunk().expect("event phase"));
        match (self.start, phase) {
            (None, 0) if self.elapsed.len() < self.calls => self.start = Some(time),
            (Some(start), 1) if time >= start => {
                self.elapsed.push(time - start);
                self.start = None;
            }
            _ => return Err(invalid("unexpected event phase, time or count")),
        }
        Ok(())
    }

    pub(super) fn finish(mut self, submitted: u64, dropped: u64) -> io::Result<Summary> {
        let records = if self.format == Format::Duration {
            1
        } else {
            2
        };
        if self.start.is_some()
            || self.elapsed.len() != self.calls
            || dropped != 0
            || submitted != records * self.calls as u64
        {
            return Err(invalid("incomplete stream or producer loss"));
        }
        self.elapsed.sort_unstable();
        let rank = |p: usize| self.elapsed[(self.calls * p).div_ceil(100) - 1];
        Ok(Summary {
            count: self.calls,
            p50: rank(50),
            p99: rank(99),
            max: rank(100),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_duration_per_call_and_no_trailing_bytes() {
        let mut report = Report::new(1, Format::Duration).unwrap();
        assert!(report.push(&[0; 16]).is_err());
        report.push(&17u64.to_ne_bytes()).unwrap();
        assert!(report.push(&[0; 8]).is_err());
        assert_eq!(report.finish(1, 0).unwrap().p50, 17);
    }

    fn event(ns: u64, phase: u64) -> Vec<u8> {
        [ns.to_ne_bytes(), phase.to_ne_bytes()].concat()
    }

    #[test]
    fn exact_ranks_for_a_reversed_sequence() {
        let mut report = Report::new(100, Format::Edges).unwrap();
        for delta in (1..=100).rev() {
            report.push(&event(10, 0)).unwrap();
            report.push(&event(10 + delta, 1)).unwrap();
        }
        assert_eq!(
            report.finish(200, 0).unwrap(),
            Summary {
                count: 100,
                p50: 50,
                p99: 99,
                max: 100
            }
        );
    }

    #[test]
    fn loss_and_incomplete_pairs_have_no_percentiles() {
        for (sent, lost) in [(1, 0), (2, 1), (3, 0)] {
            let mut report = Report::new(1, Format::Edges).unwrap();
            report.push(&event(1, 0)).unwrap();
            report.push(&event(2, 1)).unwrap();
            assert!(report.finish(sent, lost).is_err());
        }
        let mut report = Report::new(1, Format::Edges).unwrap();
        report.push(&event(1, 0)).unwrap();
        assert!(report.finish(2, 0).is_err());
    }

    #[test]
    fn invalid_input_never_advances_the_pair() {
        assert!(Report::new(0, Format::Edges).is_err());
        assert!(Report::new(MAX_CALLS + 1, Format::Edges).is_err());
        let mut report = Report::new(1, Format::Edges).unwrap();
        for bad in [vec![0; 15], vec![0; 17], event(0, 1), event(0, 2)] {
            assert!(report.push(&bad).is_err());
        }
        report.push(&event(2, 0)).unwrap();
        assert!(report.push(&event(3, 0)).is_err());
        assert!(report.push(&event(1, 1)).is_err());
        report.push(&event(2, 1)).unwrap();
        assert!(report.push(&event(3, 0)).is_err());
        assert_eq!(report.finish(2, 0).unwrap().max, 0);
    }
}
