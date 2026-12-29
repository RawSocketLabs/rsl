//! Linux BPF ring record framing and deferred acknowledgement.
//!
//! A producer reserves space before filling it. A busy header therefore
//! stops the walk even when later records are already committed. See the
//! [kernel design](https://docs.kernel.org/bpf/ringbuf.html).

use core::fmt;

#[cfg(feature = "linux")]
mod mapped;
#[cfg(feature = "linux")]
pub use mapped::{Cursor, Positions, Reader, Record};
#[cfg(feature = "linux")]
mod ready;
#[cfg(feature = "loader")]
pub(crate) mod recent;
#[cfg(feature = "linux")]
pub use ready::{Wakeup, pending, wait};
#[cfg(feature = "linux")]
mod writer;
#[cfg(feature = "linux")]
pub use writer::{Room, Writer};

/// The producer is still writing this reservation.
pub const BUSY: u32 = 1 << 31;
/// The producer abandoned this reservation.
pub const DISCARD: u32 = 1 << 30;
/// Bytes of kernel metadata preceding each payload.
pub const HEADER: usize = 8;

/// Invalid ring geometry, cursor or reservation. No bytes past the fault
/// can safely be read or acknowledged.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
#[non_exhaustive]
pub enum Fault {
    /// A ring needs a power-of-two capacity of at least one header.
    Capacity,

    /// The consumer or producer is not on an eight-byte boundary.
    Alignment,

    /// More than one ring's worth of data between consumer and producer.
    Overrun,

    /// This reservation exceeds the available bytes.
    Truncated,

    /// A supplied producer snapshot lies outside the unread window.
    Frontier,

    /// The record is larger than an empty ring, or than Linux can view.
    Oversize,
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Capacity => "invalid BPF ring capacity",
            Self::Alignment => "unaligned BPF ring cursor",
            Self::Overrun => "BPF ring cursors exceed capacity",
            Self::Truncated => "BPF record extends past producer",
            Self::Frontier => "BPF ring snapshot outside unread window",
            Self::Oversize => "record can never fit into the BPF ring",
        })
    }
}

impl core::error::Error for Fault {}

/// One validated, committed reservation, including discarded records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reservation {
    /// Payload bytes without the header or alignment padding.
    len: usize,

    /// Whether the producer discarded this reservation.
    discard: bool,
}

impl Reservation {
    /// Number of payload bytes excluding header and padding.
    #[must_use]
    pub const fn payload_len(self) -> usize {
        self.len
    }

    /// A discarded record takes up space but has no readable payload.
    #[must_use]
    pub const fn discarded(self) -> bool {
        self.discard
    }

    /// Number of bytes to advance, including header and padding.
    #[must_use]
    pub const fn stride(self) -> usize {
        (HEADER + self.len + 7) & !7
    }
}

/// Decode one native header. The closure is called only when a header
/// lies in the reserved window. Both cursors are monotonically increasing
/// native words and wrap at the address-space boundary. The offset passed
/// to the closure is relative to the start of the data pages.
///
/// Returns `None` for empty and busy rings. The caller must skip discarded
/// records using the same stride as visible ones.
///
/// # Errors
///
/// Returns a [`Fault`] for invalid ring geometry, unaligned or overrun cursors, or a
/// committed record larger than the available data.
#[inline]
pub fn inspect(
    capacity: usize,
    position: usize,
    producer: usize,
    header: impl FnOnce(usize) -> u32,
) -> Result<Option<Reservation>, Fault> {
    if capacity < HEADER || !capacity.is_power_of_two() {
        return Err(Fault::Capacity);
    }
    if (position | producer) & 7 != 0 {
        return Err(Fault::Alignment);
    }
    let available = producer.wrapping_sub(position);
    if available > capacity {
        return Err(Fault::Overrun);
    }
    if available == 0 {
        return Ok(None);
    }
    let word = header(position & (capacity - 1));
    if word & BUSY != 0 {
        return Ok(None);
    }
    let record = Reservation {
        len: (word & !(BUSY | DISCARD)) as usize,
        discard: word & DISCARD != 0,
    };
    if record.stride() > available {
        return Err(Fault::Truncated);
    }
    Ok(Some(record))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_reads_a_header_outside_a_valid_window() {
        let skip = |_| panic!("no header");
        assert_eq!(inspect(64, 8, 8, skip), Ok(None));
        assert_eq!(inspect(0, 0, 8, skip), Err(Fault::Capacity));
        assert_eq!(inspect(12, 0, 8, skip), Err(Fault::Capacity));
        assert_eq!(inspect(64, 1, 8, skip), Err(Fault::Alignment));
        assert_eq!(inspect(64, 0, 7, skip), Err(Fault::Alignment));
        assert_eq!(inspect(64, 8, 0, skip), Err(Fault::Overrun));
        assert_eq!(inspect(64, 8, 80, skip), Err(Fault::Overrun));
    }

    #[test]
    fn a_busy_record_has_no_readable_length_and_discard_still_occupies_space() {
        assert_eq!(inspect(64, 0, 8, |_| u32::MAX), Ok(None));
        assert_eq!(inspect(64, 0, 8, |_| 1), Err(Fault::Truncated));
        assert_eq!(
            inspect(64, 0, 64, |_| DISCARD | 0x39),
            Err(Fault::Truncated)
        );
        for len in 0..=56 {
            for flag in [0, DISCARD] {
                let res = inspect(64, 0, 64, |_| len | flag).unwrap().unwrap();
                assert_eq!(res.discarded(), flag == DISCARD);
                assert_eq!(res.payload_len(), len as usize);
                assert_eq!(res.stride(), 8 + (len as usize).next_multiple_of(8));
            }
        }
    }

    #[test]
    fn native_cursors_wrap_as_well_as_page_offsets() {
        let r = inspect(64, usize::MAX - 7, 8, |offset| {
            assert_eq!(offset, 56);
            3
        })
        .unwrap()
        .unwrap();
        assert_eq!(r.stride(), 16);
    }
}
