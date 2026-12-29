//! Copy records out of a ring whose programs overwrite the oldest ones.
//!
//! Nothing holds a record in place while it is read. The reader copies it
//! first, and then looks whether programs came past it in the meantime.

use super::mapped::{Cursor, geometry};
use super::{Fault, HEADER, Reservation, inspect};
use crate::mapping::Mapping;
use core::ops::BitAnd;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering, fence};
use std::ffi::CStr;
use std::io;
use std::mem;
use std::os::fd::AsFd;

/// Place of the position after the last overwritten record, in the page of
/// the producer: the third `unsigned long`.
const OVERWRITTEN: usize = 2 * size_of::<usize>();

/// How often programs may overwrite the record that is being copied before
/// a call gives up.
const ATTEMPTS: u32 = 1024;

/// Whether the kernel certainly has 32 bits, as this program may.
fn kernel_has_32_bits() -> io::Result<bool> {
    /// The personality with which a 64-bit kernel claims to be a 32-bit one.
    const CLAIMS: libc::c_int = 8;

    /// The bit of the auxiliary vector for a 64-bit PowerPC processor.
    const PROCESSOR: libc::c_ulong = 1 << 30;

    // SAFETY: The structure is only bytes, for which zero is a value.
    let mut name: libc::utsname = unsafe { mem::zeroed() };

    // SAFETY: The call fills the live structure, and the other one only asks.
    let (named, personality) =
        unsafe { (libc::uname(&raw mut name), libc::personality(0xffff_ffff)) };
    if named < 0 || personality < 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: Linux ends the text with a zero, inside of the live structure.
    let machine = unsafe { CStr::from_ptr(name.machine.as_ptr()) }.to_string_lossy();
    let wide = machine.contains("64") || machine == "s390x";

    // On these two, a 64-bit kernel hides that personality. PowerPC tells the
    // processor instead, and nothing tells it on MIPS.
    let hidden = if cfg!(target_arch = "powerpc") {
        // SAFETY: This only looks up a number that Linux gave the process.
        unsafe { libc::getauxval(libc::AT_HWCAP) }.bitand(PROCESSOR) != 0
    } else {
        cfg!(target_arch = "mips")
    };
    Ok(!wide && !hidden && personality & 0xff != CLAIMS)
}

/// Where one reader is. All positions only grow, and wrap at the end of the
/// address space.
#[derive(Debug)]
struct Place {
    /// The next record to read.
    position: usize,

    /// Bytes that were overwritten before this reader came to them.
    missed: u64,
}

impl Place {
    /// Leave out what no longer exists. `oldest` is the first record that is
    /// left and has to be loaded before `producer`. A position ahead of all
    /// records, which only a foreign writer can leave, misses nothing.
    fn catch_up(&mut self, oldest: usize, producer: usize) {
        let kept = producer.wrapping_sub(oldest);
        let unread = producer.wrapping_sub(self.position);
        if unread > kept {
            if isize::try_from(unread).is_ok() {
                self.missed = self.missed.wrapping_add((unread - kept) as u64);
            }
            self.position = oldest;
        }
    }

    /// Whether the record at this position was overwritten while the first
    /// one left moved from `before` to `now`.
    fn lost(&self, before: usize, now: usize) -> bool {
        now.wrapping_sub(before) > self.position.wrapping_sub(before)
    }
}

/// Reader of an overwriting ring. It has its own position, and copies.
#[derive(Debug)]
pub(crate) struct Copier {
    /// Tells Linux how far this reader is, which decides on waking it.
    consumer: Cursor,

    /// Page of the producer and two adjacent views of the data.
    producer: Mapping,

    /// Byte offset of the first data view in the producer mapping.
    data_offset: usize,

    /// Length of one data view, always a power of two.
    capacity: usize,

    /// The next record.
    place: Place,
}

impl Copier {
    /// Map the consumer page read-write, and the producer page followed by
    /// two contiguous views of the data read-only.
    ///
    /// # Safety
    ///
    /// `fd` must refer to an overwriting BPF ring with the indicated
    /// capacity, or equivalent pages that others write only as Linux does.
    pub(crate) unsafe fn map(fd: impl AsFd, capacity: u32) -> io::Result<Self> {
        if size_of::<usize>() != 8 && !kernel_has_32_bits()? {
            // Linux writes its own `unsigned long`, which is wider here.
            let reason = "reading an overwriting ring needs a 64-bit program on a 64-bit kernel";
            return Err(io::Error::new(io::ErrorKind::Unsupported, reason));
        }
        let fd = fd.as_fd();
        let (page, capacity, len) = geometry(capacity)?;
        let consumer = Mapping::new(fd, page, libc::PROT_READ | libc::PROT_WRITE, 0)?;
        let producer = Mapping::new(fd, len, libc::PROT_READ, page)?;
        let position = consumer.cursor().load(Ordering::Acquire);
        Ok(Self {
            consumer: Cursor::new(consumer),
            producer,
            data_offset: page,
            capacity,
            place: Place {
                position,
                missed: 0,
            },
        })
    }

    /// Bytes that were overwritten before this reader came to them.
    pub(crate) fn missed(&self) -> u64 {
        self.place.missed
    }

    fn oldest(&self) -> &AtomicUsize {
        // SAFETY: The mapping starts with a whole page, whose third word
        // Linux writes as one. Nothing makes a reference to its bytes.
        unsafe { self.producer.ptr.add(OVERWRITTEN).cast().as_ref() }
    }

    /// Replace the buffer by the next record. Returns false if there is none,
    /// or if programs overwrote each one during the copy. After a fault the
    /// reader goes on with the records that come next.
    pub(crate) fn next(&mut self, buffer: &mut Vec<u8>) -> Result<bool, Fault> {
        let mut attempts = 0;
        while attempts < ATTEMPTS {
            let oldest = self.oldest().load(Ordering::Acquire);
            let producer = self.producer.cursor().load(Ordering::Acquire);
            self.place.catch_up(oldest, producer);
            let found = self.copy(producer, buffer);

            // Pairs with the store of the producer that made room for the
            // record whose bytes were copied by mistake.
            fence(Ordering::Acquire);
            if self
                .place
                .lost(oldest, self.oldest().load(Ordering::Relaxed))
            {
                attempts += 1;
                continue;
            }

            // What was read is a record, or a real fault. The end of all
            // records is a sound place even then.
            self.place.position = match &found {
                Ok(Some(record)) => self.place.position.wrapping_add(record.stride()),
                Ok(None) => self.place.position,
                Err(_) => producer,
            };
            let word = self.consumer.word();
            word.store(self.place.position, Ordering::Release);
            match found? {
                Some(record) if record.discarded() => {}
                found => return Ok(found.is_some()),
            }
        }
        Ok(false)
    }

    /// Copy whatever is at the present position, which need not be a record.
    fn copy(&self, producer: usize, buffer: &mut Vec<u8>) -> Result<Option<Reservation>, Fault> {
        buffer.clear();
        let found = inspect(self.capacity, self.place.position, producer, |offset| {
            let start = self.data_offset + offset;

            // SAFETY: The offset is that of an aligned header in the first
            // view. Programs write at any time, so the load is atomic.
            let header = unsafe { self.producer.ptr.add(start).cast::<AtomicU32>().as_ref() };
            header.load(Ordering::Acquire)
        })?;
        let Some(record) = found.filter(|record| !record.discarded()) else {
            return Ok(found);
        };
        let start = self.data_offset + (self.place.position & (self.capacity - 1)) + HEADER;
        let end = start + record.stride() - HEADER;
        buffer.reserve(end - start);
        for at in (start..end).step_by(size_of::<usize>()) {
            // SAFETY: The whole stride is at most one capacity long, so it
            // ends inside the second view. Records are aligned to eight
            // bytes. Programs write at any time, so the load is atomic.
            let word = unsafe { self.producer.ptr.add(at).cast::<AtomicUsize>().as_ref() };
            buffer.extend_from_slice(&word.load(Ordering::Relaxed).to_ne_bytes());
        }
        buffer.truncate(record.payload_len());
        Ok(found)
    }
}

#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    use super::*;
    use crate::mapping::page_size;
    use crate::ring::{BUSY, DISCARD};
    use crate::testing;
    use std::thread;

    /// Writes as `__bpf_ringbuf_reserve` of Linux 7.3 does.
    struct Producer {
        /// All pages of the ring.
        memory: Mapping,

        /// Size of a page, also the place of the producer's words.
        page: usize,

        /// Bytes of data.
        capacity: usize,

        /// End of the last record.
        next: usize,

        /// First record that is left.
        oldest: usize,
    }

    impl Producer {
        fn word(&self, at: usize) -> &AtomicUsize {
            // SAFETY: Callers stay in the mapping and on multiples of eight.
            unsafe { self.memory.ptr.add(at).cast().as_ref() }
        }

        fn header(&self, position: usize) -> &AtomicU32 {
            let at = 2 * self.page + position % self.capacity;

            // SAFETY: As above.
            unsafe { self.memory.ptr.add(at).cast().as_ref() }
        }

        /// Returns the header, whose last store makes the record visible.
        fn reserve(&mut self, payload: &[usize]) -> (&AtomicU32, u32) {
            let len = payload.len() * 8;
            let end = self.next + HEADER + len;
            while end - self.oldest > self.capacity - 1 {
                let header = self.header(self.oldest).load(Ordering::Relaxed);
                assert_eq!(header & BUSY, 0);
                self.oldest += HEADER + (header & !DISCARD) as usize;
            }
            self.word(self.page + OVERWRITTEN)
                .store(self.oldest, Ordering::Relaxed);

            // Linux has no barrier here, which matters on machines that
            // reorder stores. The test is about the reader.
            fence(Ordering::Release);
            let start = self.next;
            let len = u32::try_from(len).unwrap();
            self.header(start).store(len | BUSY, Ordering::Relaxed);
            self.word(self.page).store(end, Ordering::Release);
            for (index, value) in payload.iter().enumerate() {
                let at = 2 * self.page + start % self.capacity + HEADER + index * 8;
                self.word(at).store(*value, Ordering::Relaxed);
            }
            self.next = end;
            (self.header(start), len)
        }

        fn push(&mut self, payload: &[usize]) {
            let (header, len) = self.reserve(payload);
            header.store(len, Ordering::Release);
        }
    }

    fn ring() -> (Producer, Copier) {
        let page = page_size().unwrap();
        let (file, memory) = testing::pages(page).unwrap();
        let producer = Producer {
            memory,
            page,
            capacity: page,
            next: 0,
            oldest: 0,
        };

        // SAFETY: The file has the pages of a ring, and the producer writes
        // them as Linux does.
        let reader = unsafe { Copier::map(&file, u32::try_from(page).unwrap()) }.unwrap();
        (producer, reader)
    }

    fn read(reader: &mut Copier) -> Option<Vec<usize>> {
        let mut bytes = Vec::new();
        let words = |word: &[u8]| usize::from_ne_bytes(word.try_into().unwrap());
        reader
            .next(&mut bytes)
            .unwrap()
            .then(|| bytes.chunks_exact(8).map(words).collect())
    }

    #[test]
    fn a_reader_that_is_late_gets_the_newest_records() {
        let (mut producer, mut reader) = ring();
        assert_eq!(read(&mut reader), None);
        for number in 0..1000 {
            producer.push(&[number]);
        }

        // One record less than a full ring, as Linux keeps a byte free.
        let kept = producer.capacity / 16 - 1;
        for number in 1000 - kept..1000 {
            assert_eq!(read(&mut reader), Some(vec![number]));
        }
        assert_eq!(read(&mut reader), None);
        assert_eq!(reader.missed(), (1000 - kept as u64) * 16);
        assert_eq!(producer.word(0).load(Ordering::Relaxed), producer.next);

        producer.push(&[7, 8]);
        assert_eq!(read(&mut reader), Some(vec![7, 8]));
        assert_eq!(reader.missed(), (1000 - kept as u64) * 16);
    }

    #[test]
    fn unfinished_records_wait_and_unused_ones_are_passed() {
        let (mut producer, mut reader) = ring();
        let (header, len) = producer.reserve(&[1]);
        assert_eq!(read(&mut reader), None);
        header.store(len | DISCARD, Ordering::Release);
        assert_eq!(read(&mut reader), None);
        assert_eq!(producer.word(0).load(Ordering::Relaxed), 16);
        producer.push(&[2]);
        assert_eq!(read(&mut reader), Some(vec![2]));
        assert_eq!(reader.missed(), 0);
    }

    #[test]
    fn records_come_without_their_padding() {
        let (mut producer, mut reader) = ring();
        let bytes = usize::from_ne_bytes(*b"abcdefgh");
        producer.reserve(&[bytes]).0.store(3, Ordering::Release);
        producer
            .reserve(&[bytes, bytes])
            .0
            .store(9, Ordering::Release);
        let mut record = Vec::new();
        assert!(reader.next(&mut record).unwrap());
        assert_eq!(record, b"abc");
        assert!(reader.next(&mut record).unwrap());
        assert_eq!(record, b"abcdefgha");
        assert!(!reader.next(&mut record).unwrap());
    }

    #[test]
    fn a_reader_goes_on_after_a_fault() {
        let (mut producer, mut reader) = ring();
        producer.push(&[1]);
        reader.place.position = 4;
        assert!(reader.next(&mut Vec::new()).is_err());
        assert_eq!(producer.word(0).load(Ordering::Relaxed), 16);
        assert_eq!(read(&mut reader), None);
        producer.push(&[2]);
        assert_eq!(read(&mut reader), Some(vec![2]));
    }

    #[test]
    fn a_position_outside_the_records_moves_to_the_oldest() {
        // Behind, and ahead of all records.
        for (position, behind) in [(3, true), (1000 * 16 + 5, false), (usize::MAX, true)] {
            let (mut producer, mut reader) = ring();
            for number in 0..1000 {
                producer.push(&[number]);
            }
            let kept = producer.capacity / 16 - 1;
            reader.place.position = position;
            assert_eq!(read(&mut reader), Some(vec![1000 - kept]));
            let oldest = (1000 - kept) * 16;
            let missed = if behind {
                oldest.wrapping_sub(position)
            } else {
                0
            };
            assert_eq!(reader.missed(), missed as u64);
        }
    }

    #[test]
    fn positions_wrap() {
        let mut place = Place {
            position: usize::MAX - 7,
            missed: 0,
        };
        place.catch_up(usize::MAX - 7, 8);
        assert_eq!((place.position, place.missed), (usize::MAX - 7, 0));
        assert!(!place.lost(usize::MAX - 15, usize::MAX - 7));
        assert!(place.lost(usize::MAX - 15, 0));
        place.catch_up(8, 16);
        assert_eq!((place.position, place.missed), (8, 16));
        assert!(!place.lost(8, 8));
        assert!(place.lost(8, 16));
    }

    #[test]
    fn a_record_that_changes_during_the_copy_is_never_returned() {
        let (mut producer, mut reader) = ring();
        let count = 2_000_000;
        let end = thread::scope(|scope| {
            let writer = scope.spawn(|| {
                for number in 1..=count {
                    producer.push(&[number; 24][..=number % 24]);
                }
                producer.next as u64
            });
            let (mut last, mut bytes) = (0, 0);
            while last != count {
                let Some(record) = read(&mut reader) else {
                    continue;
                };
                let number = record[0];
                assert!(number > last);
                assert_eq!(record, [number; 24][..=number % 24]);
                bytes += (HEADER + record.len() * 8) as u64;
                last = number;
            }
            assert_eq!(bytes + reader.missed(), writer.join().unwrap());
            bytes
        });
        assert_ne!(end, 0);
    }
}
