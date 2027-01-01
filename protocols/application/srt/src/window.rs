//! The active prefix of a rotating send buffer spans consecutive 31-bit
//! sequence numbers. Slot storage is reused after cumulative feedback.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::time::Duration;

use crate::caller::timestamp;
use crate::{Error, Header, Loss, Packet};

const MASK: u32 = 0x7fff_ffff;
const HALF: u32 = 1 << 30;

/// One complete message retained for possible retransmission.
#[derive(Default)]
pub(super) struct Message {
    /// Original packet number, modulo 2^31.
    sequence: u32,

    /// Original message number from one through 2^26 - 1.
    number: u32,

    /// Origin timestamp retained across repairs.
    pub(super) submitted: Duration,

    /// Last send time for timeout-based recovery.
    pub(super) sent: Duration,

    /// A request for this packet is already pending.
    requested: bool,

    /// Payload storage reused when the slot rotates.
    bytes: Vec<u8>,
}

impl Message {
    /// Live delivery uses timestamps to determine order.
    //~ models ietf-sharabayko-srt#4.5
    //~ models ietf-sharabayko-srt#7.1
    pub(super) fn packet(&self, peer: u32, repair: bool) -> Packet<'_> {
        let mut packet = Packet::data(
            self.sequence,
            self.number,
            timestamp(self.submitted),
            peer,
            &self.bytes,
        );
        if let Header::Data { retransmitted, .. } = &mut packet.header {
            *retransmitted = repair;
        }
        packet
    }
}

/// Transmission order, followed by reusable slots. No receive-side data.
pub(super) struct Window {
    /// Oldest outstanding first. Retired slots rotate to the back.
    slots: VecDeque<Message>,

    /// Length of the outstanding prefix.
    active: usize,

    /// Number of retired positions since the handshake, saturating.
    retired: u32,

    /// Sequence for the next new packet.
    next: u32,

    /// Next message number.
    number: u32,

    /// Number of distinct losses still queued.
    queued: usize,

    /// Earliest possible queued packet index.
    scan: usize,

    /// Scratch space for merging clipped loss intervals.
    ranges: Vec<(usize, usize)>,
}

impl Window {
    pub(super) const fn new(initial: u32) -> Self {
        Self {
            slots: VecDeque::new(),
            active: 0,
            retired: 0,
            next: initial,
            number: 1,
            queued: 0,
            scan: 0,
            ranges: Vec::new(),
        }
    }

    pub(super) const fn len(&self) -> usize {
        self.active
    }

    pub(super) const fn has_repairs(&self) -> bool {
        self.queued != 0
    }

    pub(super) fn oldest(&self) -> Option<&Message> {
        if self.active == 0 {
            None
        } else {
            self.slots.front()
        }
    }

    fn base(&self) -> u32 {
        self.oldest().map_or(self.next, |m| m.sequence)
    }

    /// Insert only after the caller has checked flow control, size and pacing.
    pub(super) fn push(&mut self, now: Duration, bytes: &[u8]) -> Result<&Message, Error> {
        if self.active == self.slots.len() {
            self.slots.try_reserve(1).map_err(|_| Error::Capacity)?;
            self.slots.push_back(Message::default());
        }
        let slot = &mut self.slots[self.active];
        slot.bytes.clear();
        slot.bytes
            .try_reserve_exact(bytes.len())
            .map_err(|_| Error::Capacity)?;
        slot.bytes.extend_from_slice(bytes);
        slot.sequence = self.next;
        slot.number = self.number;
        slot.submitted = now;
        slot.sent = now;
        slot.requested = false;
        self.active += 1;
        self.next = (self.next + 1) & MASK;
        self.number = if self.number == 0x03ff_ffff {
            1
        } else {
            self.number + 1
        };
        Ok(slot)
    }

    /// The first unacknowledged packet must lie between base and next.
    /// An old or impossible ACK cannot release storage or change flow credit.
    //~ models ietf-sharabayko-srt#4.8.1
    pub(super) fn acknowledge(&mut self, next: u32) -> bool {
        let Ok(count) = usize::try_from(next.wrapping_sub(self.base()) & MASK) else {
            return false;
        };
        if next > MASK || count > self.active {
            return false;
        }
        for _ in 0..count {
            let slot = self
                .slots
                .pop_front()
                .expect("count bounded by active slots");
            self.queued -= usize::from(slot.requested);
            self.slots.push_back(slot);
        }
        self.retired = self
            .retired
            .saturating_add(u32::try_from(count).unwrap_or(u32::MAX));
        self.active -= count;
        self.scan = self.scan.saturating_sub(count);
        true
    }

    /// A cumulative position already passed within the previous window.
    pub(super) fn retired(&self, next: u32, window: u32) -> bool {
        let behind = self.base().wrapping_sub(next) & MASK;
        next <= MASK && behind != 0 && behind <= self.retired.min(window)
    }

    /// Check the whole report before mutating any slot. Clip to the send
    /// window, then visit each requested packet at most once per report.
    //~ models ietf-sharabayko-srt#4.8.2
    pub(super) fn losses(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.is_empty() || bytes.len() > 1456 {
            return Ok(());
        }
        self.ranges.clear();
        self.ranges
            .try_reserve(bytes.len() / 4)
            .map_err(|_| Error::Capacity)?;
        let base = self.base();
        for loss in Loss::read(bytes) {
            let Ok(loss) = loss else { return Ok(()) };
            let (first, last) = match loss {
                Loss::Single(number) => (number, number),
                Loss::Range { first, last } => (first, last),
            };
            let width = last.wrapping_sub(first) & MASK;
            if width >= HALF {
                return Ok(());
            }

            // Express the interval relative to the oldest packet even if
            // either the window or the range crosses the sequence wrap.
            let offset = first.wrapping_sub(base) & MASK;
            let start = if offset < HALF {
                i64::from(offset)
            } else {
                i64::from(offset) - (1 << 31)
            };
            let end = start + i64::from(width) + 1;
            let begin = usize::try_from(start.max(0)).unwrap_or(usize::MAX);
            let limit = usize::try_from(end.max(0))
                .unwrap_or(usize::MAX)
                .min(self.active);
            if begin < limit {
                self.ranges.push((begin, limit));
            }
        }
        self.ranges.sort_unstable();
        let mut visited = 0;
        for &(begin, limit) in &self.ranges {
            for index in begin.max(visited)..limit {
                let slot = &mut self.slots[index];
                if !slot.requested {
                    slot.requested = true;
                    self.scan = if self.queued == 0 {
                        index
                    } else {
                        self.scan.min(index)
                    };
                    self.queued += 1;
                }
            }
            visited = visited.max(limit);
        }
        Ok(())
    }

    /// Serve explicit requests first. A lost final packet has no successor
    /// to expose the gap, so retry the oldest packet on timeout as well.
    pub(super) fn repair(&mut self, now: Duration, timed_out: bool) -> Option<&Message> {
        let index = if self.queued == 0 {
            if !timed_out || self.active == 0 {
                return None;
            }
            0
        } else {
            let index = (self.scan..self.active).find(|&i| self.slots[i].requested)?;
            self.scan = index + 1;
            self.queued -= 1;
            index
        };
        let slot = &mut self.slots[index];
        slot.requested = false;
        slot.sent = now;
        Some(slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_numbers_skip_zero_at_wrap() {
        let mut window = Window::new(MASK);
        window.number = 0x03ff_ffff;
        let first = window.push(Duration::ZERO, b"a").unwrap();
        assert_eq!((first.sequence, first.number), (MASK, 0x03ff_ffff));
        let second = window.push(Duration::ZERO, b"b").unwrap();
        assert_eq!((second.sequence, second.number), (0, 1));
    }
}
