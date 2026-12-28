use super::{Fault, HEADER, Reservation, inspect};
use crate::mapping::{Mapping, page_size};
use core::cell::Cell;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::Arc;

impl Mapping {
    pub(super) fn cursor(&self) -> &AtomicUsize {
        // SAFETY: Both mappings start at page-aligned native cursor words.
        // The constructors require an atomic producer and consumer.
        unsafe { self.ptr.cast::<AtomicUsize>().as_ref() }
    }
}

/// Size of a page and of the data, and the length of the mapping that starts
/// at the producer page and shows the data twice.
pub(super) fn geometry(capacity: u32) -> io::Result<(usize, usize, usize)> {
    let page = page_size()?;
    let capacity = capacity as usize;
    let len = capacity
        .checked_mul(2)
        .and_then(|n| n.checked_add(page))
        .filter(|&n| isize::try_from(n).is_ok() && capacity >= page && capacity.is_power_of_two())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, Fault::Capacity))?;
    Ok((page, capacity, len))
}

/// Shared cursor storage whose sole access is through an atomic word.
#[derive(Debug)]
struct CursorPage {
    /// Mapping that keeps the atomic word valid.
    mapping: Mapping,
}

// SAFETY: This private page exposes only an aligned native atomic word.
// All readers and the sole writer use atomic access. The last owner
// unmaps the page only after every observer has gone away.
unsafe impl Sync for CursorPage {}

/// A read-only view of a ring position. Cloning shares the same page
/// without borrowing a record or creating another mapping.
#[derive(Clone, Debug)]
pub struct Cursor(Arc<CursorPage>);

impl Cursor {
    /// Map just the consumer word.
    ///
    /// # Safety
    /// The descriptor must back a Linux BPF ring or equivalent pages. The
    /// backing storage must stay valid and the cursor must only be updated
    /// with atomic stores until the final clone is dropped.
    ///
    /// # Errors
    ///
    /// Returns the OS error if the consumer page cannot be mapped.
    pub unsafe fn map(fd: impl AsFd) -> io::Result<Self> {
        Self::at(fd.as_fd(), 0)
    }

    pub(super) fn at(fd: BorrowedFd<'_>, offset: usize) -> io::Result<Self> {
        Mapping::new(fd, size_of::<AtomicUsize>(), libc::PROT_READ, offset).map(Self::new)
    }

    pub(super) fn new(mapping: Mapping) -> Self {
        Self(Arc::new(CursorPage { mapping }))
    }

    pub(super) fn word(&self) -> &AtomicUsize {
        self.0.mapping.cursor()
    }

    /// Read the current cursor using acquire ordering.
    #[must_use]
    pub fn read(&self) -> u64 {
        self.word().load(Ordering::Acquire) as u64
    }
}

/// Read-only views for monitoring a ring handled by a different reader.
#[derive(Debug)]
pub struct Positions {
    /// First unacknowledged byte.
    pub consumer: Cursor,

    /// End of the last reservation, which may still be busy.
    pub producer: Cursor,
}

impl Positions {
    /// Map both native cursor words.
    ///
    /// # Safety
    /// Both pages must meet the requirements of [`Cursor::map`].
    ///
    /// # Errors
    ///
    /// Fails when the page size is invalid or either cursor page cannot be mapped.
    pub unsafe fn map(fd: impl AsFd) -> io::Result<Self> {
        let fd = fd.as_fd();
        Ok(Self {
            consumer: Cursor::at(fd, 0)?,
            producer: Cursor::at(fd, page_size()?)?,
        })
    }
}

/// Single consumer of a non-overwriting Linux BPF ring.
///
/// [`Record::consume`] moves only a local cursor. [`Reader::publish`] makes
/// that progress visible to the producer. Dropping the reader never
/// publishes it. A record holds an immutable borrow of the mapping, so its
/// payload cannot be used after acknowledgement.
///
/// ```compile_fail
/// use rsl_ebpf::ring::Reader;
/// fn stale(reader: &mut Reader) {
///     let record = reader.read().unwrap().unwrap();
///     record.consume();
///     reader.publish();
///     println!("{:?}", record.data());
/// }
/// ```
#[derive(Debug)]
pub struct Reader {
    /// Shared consumer word updated only on publication.
    consumer: Cursor,

    /// Read-only producer page and two adjacent views of the data.
    producer: Mapping,

    /// Byte offset of the first data view in the producer mapping.
    data_offset: usize,

    /// Length of one data view, always a power of two.
    capacity: usize,

    /// Last position made visible to the producer.
    published: usize,

    /// Local progress that can still be rewound.
    position: Cell<usize>,
}

impl Reader {
    /// Map the consumer page read-write, and the producer page followed by
    /// two contiguous views of the data read-only.
    ///
    /// # Safety
    /// `fd` must refer to a non-overwriting BPF ring with the indicated
    /// capacity, or equivalent pages following the Linux reservation and
    /// commit protocol. No other consumer may advance the shared cursor
    /// or change committed payloads while this reader exists. Keep the
    /// backing storage valid for the reader's lifetime. The consumer
    /// page must stay valid and atomically updated until all observers
    /// returned by [consumer](Self::consumer) have also been dropped.
    ///
    /// # Errors
    ///
    /// Rejects invalid page or ring geometry and a misaligned consumer cursor. Mapping
    /// failures retain their OS error.
    pub unsafe fn map(fd: impl AsFd, capacity: u32) -> io::Result<Self> {
        let fd = fd.as_fd();
        let (page, capacity, len) = geometry(capacity)?;
        let consumer = Mapping::new(fd, page, libc::PROT_READ | libc::PROT_WRITE, 0)?;
        let producer = Mapping::new(fd, len, libc::PROT_READ, page)?;
        let published = consumer.cursor().load(Ordering::Acquire);
        if published & 7 != 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, Fault::Alignment));
        }
        Ok(Self {
            consumer: Cursor::new(consumer),
            producer,
            data_offset: page,
            capacity,
            published,
            position: Cell::new(published),
        })
    }

    /// The first byte that may still be replayed after a crash.
    pub fn published(&self) -> u64 {
        self.published as u64
    }

    /// Observe publication without mapping another page. The observer
    /// can outlive the reader and sees only shared progress, never local
    /// consumption or rewind. Clone only when a separate owner needs it.
    pub fn consumer(&self) -> Cursor {
        self.consumer.clone()
    }

    /// The end of the most recent reservation, potentially still busy.
    pub fn producer(&self) -> u64 {
        self.producer.cursor().load(Ordering::Acquire) as u64
    }

    /// The next local read position, possibly ahead of [`Self::published`].
    pub fn position(&self) -> u64 {
        self.position.get() as u64
    }

    #[inline]
    fn reservation(&self, at: usize, limit: Option<usize>) -> Result<Option<Reservation>, Fault> {
        let producer = self.producer.cursor().load(Ordering::Acquire);
        if producer.wrapping_sub(self.published) > self.capacity {
            return Err(Fault::Overrun);
        }
        let end = limit.unwrap_or(producer);
        if limit.is_some() {
            if producer & 7 != 0 {
                return Err(Fault::Alignment);
            }
            let available = producer.wrapping_sub(at);
            if available > self.capacity || end.wrapping_sub(at) > available {
                return Err(Fault::Frontier);
            }
        }
        inspect(self.capacity, at, end, |offset| {
            let start = self.data_offset + offset;

            // SAFETY: inspect checked that a full header is available and
            // aligned in the first data mapping. Only validated boundaries
            // are traversed. Acquire pairs with the kernel's commit.
            let header = unsafe { self.producer.ptr.add(start).cast::<AtomicU32>().as_ref() };
            header.load(Ordering::Acquire)
        })
    }

    /// Borrow the next committed payload, advancing locally past discarded
    /// records. Returns the same record until consumed or rewound.
    ///
    /// # Errors
    ///
    /// Returns a [`Fault`] if the ring cursors or the next committed record are
    /// inconsistent.
    #[inline]
    pub fn read(&self) -> Result<Option<Record<'_>>, Fault> {
        self.read_to(None)
    }

    /// Read up to a previously sampled [producer](Self::producer) position.
    /// Discards and [lookahead](Record::adjacent) respect the same boundary,
    /// even if more reservations arrive during the pass. A busy reservation
    /// returns `None` before the boundary. Compare [position](Self::position)
    /// with `end` to tell whether the pass is complete. Publish discard-only
    /// progress too.
    ///
    /// Supply a snapshot from this reader, still within its unread window.
    /// A position in the middle of a record fails when that record is reached.
    ///
    /// # Errors
    ///
    /// Returns a [`Fault`] for an invalid boundary, inconsistent cursors or a committed
    /// record that crosses the boundary.
    #[inline]
    pub fn read_before(&self, end: u64) -> Result<Option<Record<'_>>, Fault> {
        self.read_to(Some(usize::try_from(end).map_err(|_| Fault::Frontier)?))
    }

    #[inline]
    fn read_to(&self, limit: Option<usize>) -> Result<Option<Record<'_>>, Fault> {
        let mut position = self.position.get();
        while let Some(reservation) = self.reservation(position, limit)? {
            if !reservation.discarded() {
                return Ok(Some(Record {
                    reader: self,
                    position,
                    reservation,
                    limit,
                }));
            }
            position = position.wrapping_add(reservation.stride());
            self.position.set(position);
        }
        Ok(None)
    }

    /// Make all locally consumed records available for replay.
    pub fn rewind(&mut self) {
        self.position.set(self.published);
    }

    /// Acknowledge the locally consumed prefix in one release store.
    /// No store is issued when the prefix is empty.
    #[inline]
    pub fn publish(&mut self) {
        let next = self.position.get();
        if next != self.published {
            self.consumer.word().store(next, Ordering::Release);
            self.published = next;
        }
    }
}

/// A committed, non-discarded record. The mapping and the record's bounds
/// are inseparable. A record cannot acknowledge another ring.
#[derive(Clone, Copy, Debug)]
pub struct Record<'a> {
    /// Reader whose borrow prevents publication while this payload is live.
    reader: &'a Reader,

    /// Absolute header position in wrapping cursor units.
    position: usize,

    /// Validated payload size and disposition.
    reservation: Reservation,

    /// Optional producer snapshot bounding this read and lookahead.
    limit: Option<usize>,
}

impl<'a> Record<'a> {
    /// Absolute position of this record's header.
    #[must_use]
    pub fn position(self) -> u64 {
        self.position as u64
    }

    /// The entire reserved payload, excluding the header and alignment padding.
    #[inline]
    #[must_use]
    pub fn data(self) -> &'a [u8] {
        let ring = self.reader;
        let offset = ring.data_offset + (self.position & (ring.capacity - 1)) + HEADER;

        // SAFETY: inspect bounded the entire padded reservation by the
        // committed window and capacity. The second view covers a wrap.
        // Neither publish nor unmap can occur while these bytes are borrowed.
        unsafe {
            core::slice::from_raw_parts(
                ring.producer.ptr.add(offset).as_ptr(),
                self.reservation.payload_len(),
            )
        }
    }

    fn end(self) -> usize {
        self.position.wrapping_add(self.reservation.stride())
    }

    /// Look ahead exactly one physical record without consuming it. A
    /// discard breaks adjacency, just like a busy or absent record.
    ///
    /// # Errors
    ///
    /// Returns a [`Fault`] if the next reservation or its boundary is invalid.
    #[inline]
    pub fn adjacent(self) -> Result<Option<Self>, Fault> {
        let position = self.end();
        Ok(self
            .reader
            .reservation(position, self.limit)?
            .filter(|r| !r.discarded())
            .map(|reservation| Self {
                reader: self.reader,
                position,
                reservation,
                limit: self.limit,
            }))
    }

    /// Advance the local cursor through this record, including any preceding
    /// lookahead records. Consuming an older record never rewinds progress.
    #[inline]
    pub fn consume(self) {
        let ring = self.reader;
        let end = self.end();
        if end.wrapping_sub(ring.published) > ring.position.get().wrapping_sub(ring.published) {
            ring.position.set(end);
        }
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
