use super::mapped::Cursor;
use super::{Fault, HEADER};
use crate::mapping::{Mapping, page_size};
use core::ops::{Deref, DerefMut};
use core::slice::{from_raw_parts, from_raw_parts_mut};
use core::sync::atomic::Ordering;
use std::io;
use std::os::fd::AsFd;

/// Most bytes that a program can view (`DYNPTR_MAX_SIZE`).
const VIEW: usize = (1 << 24) - 1;

/// Single producer of a Linux user ring, whose records a BPF program reads.
///
/// [`Room::commit`] makes a record visible. Room that is dropped before is
/// free again.
#[derive(Debug)]
pub struct Writer {
    /// How far the kernel has read.
    consumer: Cursor,

    /// Producer page and two adjacent views of the data.
    producer: Mapping,

    /// Byte offset of the first data view in the producer mapping.
    data_offset: usize,

    /// Length of one data view, always a power of two.
    capacity: usize,

    /// End of the last committed record.
    position: usize,
}

impl Writer {
    /// Map the consumer page read-only, and the producer page followed by two
    /// contiguous views of the data read-write.
    ///
    /// # Safety
    /// `fd` must refer to a user ring with the indicated capacity, or
    /// equivalent pages whose consumer reads only committed records. Nothing
    /// else may write to its records or its producer position while this
    /// writer exists. Keep the backing storage valid for its lifetime.
    ///
    /// # Errors
    ///
    /// Rejects invalid page or ring geometry and a misaligned producer cursor.
    /// Mapping failures retain their OS error.
    pub unsafe fn map(fd: impl AsFd, capacity: u32) -> io::Result<Self> {
        let fd = fd.as_fd();
        let page = page_size()?;
        let capacity = capacity as usize;
        let len = capacity
            .checked_mul(2)
            .and_then(|n| n.checked_add(page))
            .filter(|&n| {
                isize::try_from(n).is_ok() && capacity >= page && capacity.is_power_of_two()
            })
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, Fault::Capacity))?;
        let consumer = Cursor::at(fd, 0)?;
        let producer = Mapping::new(fd, len, libc::PROT_READ | libc::PROT_WRITE, page)?;
        let position = producer.cursor().load(Ordering::Acquire);
        if position & 7 != 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, Fault::Alignment));
        }
        Ok(Self {
            consumer,
            producer,
            data_offset: page,
            capacity,
            position,
        })
    }

    /// Bytes that the kernel has not read, with headers and padding.
    ///
    /// # Errors
    ///
    /// Returns a [`Fault`] if the ring cursors are inconsistent.
    pub fn unread(&self) -> Result<usize, Fault> {
        let consumed = self.consumer.word().load(Ordering::Acquire);
        let unread = self.position.wrapping_sub(consumed);
        if consumed & 7 != 0 {
            Err(Fault::Alignment)
        } else if unread > self.capacity {
            Err(Fault::Overrun)
        } else {
            Ok(unread)
        }
    }

    /// Whether there is room for a record of `len` bytes.
    ///
    /// # Errors
    ///
    /// Returns [`Fault::Oversize`] for a record that can never fit, and
    /// another [`Fault`] if the ring cursors are inconsistent.
    pub fn fits(&self, len: usize) -> Result<bool, Fault> {
        if len > VIEW.min(self.capacity - HEADER) {
            return Err(Fault::Oversize);
        }
        Ok(stride(len) <= self.capacity - self.unread()?)
    }

    /// Take room for a record of `len` bytes. `None` while there is too
    /// little.
    ///
    /// # Errors
    ///
    /// As for [`Self::fits`].
    pub fn reserve(&mut self, len: usize) -> Result<Option<Room<'_>>, Fault> {
        Ok(self.fits(len)?.then_some(Room { writer: self, len }))
    }
}

/// Bytes that a record takes from the ring, with its header and padding.
const fn stride(len: usize) -> usize {
    (HEADER + len).next_multiple_of(8)
}

/// Free room for one record in a [`Writer`]. It still has bytes of earlier
/// records, so write all of it.
#[derive(Debug)]
#[must_use = "a program sees the record only after `commit`"]
pub struct Room<'a> {
    /// Writer that cannot give out the same room meanwhile.
    writer: &'a mut Writer,

    /// Bytes of the record without its header and padding.
    len: usize,
}

impl Room<'_> {
    /// Offset of the header in the producer mapping.
    fn header(&self) -> usize {
        let ring = &self.writer;
        ring.data_offset + (ring.position & (ring.capacity - 1))
    }

    /// Make the record visible to a program.
    pub fn commit(self) {
        // `reserve` keeps the length far below the two flag bits.
        #[allow(clippy::cast_possible_truncation)]
        let len = self.len as u32;
        let next = self.writer.position.wrapping_add(stride(self.len));
        let header = self.header();
        let producer = &self.writer.producer;

        // SAFETY: The position is a multiple of eight, so the header is
        // aligned and inside of the first data view. `reserve` found it free,
        // and the kernel reads it only after the store below.
        unsafe { producer.ptr.add(header).cast::<[u32; 2]>().write([len, 0]) };
        producer.cursor().store(next, Ordering::Release);
        self.writer.position = next;
    }
}

impl Deref for Room<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        let start = self.header() + HEADER;

        // SAFETY: `reserve` found the whole record free. The kernel does not
        // touch it before `commit`, and this borrows the only writer. The
        // second view covers a wrap. The pages always have initialized bytes.
        unsafe { from_raw_parts(self.writer.producer.ptr.add(start).as_ptr(), self.len) }
    }
}

impl DerefMut for Room<'_> {
    fn deref_mut(&mut self) -> &mut [u8] {
        let start = self.header() + HEADER;

        // SAFETY: As for `deref`, and this borrows the room exclusively.
        unsafe { from_raw_parts_mut(self.writer.producer.ptr.add(start).as_ptr(), self.len) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ring::{Reservation, inspect};
    use std::fs::File;
    use std::os::unix::fs::FileExt;

    /// File-backed pages of a user ring whose reader is the test.
    struct Fixture {
        /// Consumer page, producer page and two data views.
        file: File,

        /// Native page size, also the capacity.
        page: usize,
    }

    impl Fixture {
        fn new(position: usize) -> Self {
            let file = tempfile::tempfile().unwrap();
            let page = page_size().unwrap();
            file.set_len((4 * page) as u64).unwrap();
            let fixture = Self { file, page };
            fixture.set(0, position);
            fixture.set(page, position);
            fixture
        }

        fn set(&self, offset: usize, position: usize) {
            let bytes = position.to_ne_bytes();
            self.file.write_all_at(&bytes, offset as u64).unwrap();
        }

        fn bytes<const N: usize>(&self, offset: usize) -> [u8; N] {
            let mut bytes = [0; N];
            self.file.read_exact_at(&mut bytes, offset as u64).unwrap();
            bytes
        }

        fn writer(&self) -> Writer {
            // SAFETY: This test owns the pages and is their only consumer.
            unsafe { Writer::map(&self.file, u32::try_from(self.page).unwrap()) }.unwrap()
        }

        /// The record at a position, as the kernel finds it.
        fn record(&self, position: usize) -> Option<Reservation> {
            let producer = usize::from_ne_bytes(self.bytes(self.page));
            let header = |offset| u32::from_ne_bytes(self.bytes(2 * self.page + offset));
            inspect(self.page, position, producer, header).unwrap()
        }
    }

    #[test]
    fn a_record_appears_only_when_it_is_committed() {
        let ring = Fixture::new(0);
        let mut writer = ring.writer();
        let mut room = writer.reserve(5).unwrap().unwrap();
        room.copy_from_slice(b"first");
        assert!(ring.record(0).is_none());
        room.commit();
        assert_eq!(ring.record(0).unwrap().payload_len(), 5);
        assert_eq!(ring.bytes(2 * ring.page + 8), *b"first");

        // Dropped room is given out again.
        drop(writer.reserve(100).unwrap().unwrap());
        writer.reserve(1).unwrap().unwrap().commit();
        assert_eq!(ring.record(16).unwrap().payload_len(), 1);
        assert!(ring.record(32).is_none());
        assert_eq!(writer.unread(), Ok(32));

        // Another writer continues behind the last record.
        drop(writer);
        assert_eq!(ring.writer().position, 32);
    }

    #[test]
    fn a_full_ring_has_no_room_until_the_kernel_reads() {
        let ring = Fixture::new(0);
        let mut writer = ring.writer();
        writer.reserve(ring.page - 16).unwrap().unwrap().commit();
        assert!(writer.reserve(1).unwrap().is_none());
        writer.reserve(0).unwrap().unwrap().commit();
        assert_eq!(writer.unread(), Ok(ring.page));
        assert!(writer.reserve(0).unwrap().is_none());
        assert_eq!(writer.reserve(ring.page - 7).unwrap_err(), Fault::Oversize);
        ring.set(0, ring.page);
        assert_eq!(writer.unread(), Ok(0));
        assert!(writer.reserve(ring.page - 8).unwrap().is_some());
    }

    #[test]
    fn a_record_can_cross_the_end_of_the_data() {
        let ring = Fixture::new(0);
        let position = ring.page - 16;
        ring.set(0, position);
        ring.set(ring.page, position);
        let mut writer = ring.writer();
        let mut room = writer.reserve(24).unwrap().unwrap();
        room.fill(7);
        room.commit();
        assert_eq!(ring.record(position).unwrap().payload_len(), 24);
        assert_eq!(writer.position, ring.page + 16);
        assert_eq!(ring.bytes(3 * ring.page - 8), [7; 24]);
    }

    #[test]
    fn inconsistent_cursors_never_give_room() {
        let ring = Fixture::new(0);
        let mut writer = ring.writer();
        ring.set(0, 8);
        assert_eq!(writer.reserve(1).unwrap_err(), Fault::Overrun);
        ring.set(0, 4);
        assert_eq!(writer.reserve(1).unwrap_err(), Fault::Alignment);
        let ring = Fixture::new(3);

        // SAFETY: As in `writer`.
        let error = unsafe { Writer::map(&ring.file, u32::try_from(ring.page).unwrap()) };
        assert_eq!(error.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}
