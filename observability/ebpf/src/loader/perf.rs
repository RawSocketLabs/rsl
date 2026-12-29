//! Perf event arrays: events in one buffer for each CPU, and counters.

use std::io;
use std::marker::PhantomData;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::maps::{cpus, impl_map, mismatch};
use super::{EventError, MapData};
use crate::Plain;
use crate::mapping::{Mapping, page_size};
use crate::maps::Mismatch;
use crate::program::Counter;
use crate::ring::{self, Fault};
use crate::sys::{self, Event, invalid};
use crate::uapi::MapType;

/// Offsets in `struct perf_event_mmap_page`. The numbers there have 64 bits,
/// but Linux computes with as many as a pointer has, and so does this module.
const HEAD: usize = 1024 + LOW;
const TAIL: usize = 1032 + LOW;

/// Offset of the lower bits in such a number.
const LOW: usize = if cfg!(target_endian = "big") {
    size_of::<u64>() - size_of::<usize>()
} else {
    0
};

/// `PERF_RECORD_LOST` and `PERF_RECORD_SAMPLE`.
const LOST: u32 = 2;
const SAMPLE: u32 = 9;

/// Bytes of `struct perf_event_header`.
const HEADER: usize = 8;

/// A map of the kind `PerfEvents` or `PerfCounters`. The kernel cannot tell
/// them apart, so choose by what the program does with it.
///
/// It can be filled once, by [`Self::events`] or [`Self::count`].
#[derive(Debug)]
pub struct PerfArray(MapData);

impl_map!(PerfArray, 0);

impl TryFrom<MapData> for PerfArray {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        let layout = map.spec().layout;
        if layout.kind != MapType::PerfEventArray.number() {
            return Err(mismatch(Mismatch::Kind));
        }
        if layout.key_size != 4 {
            return Err(mismatch(Mismatch::KeySize));
        }
        if layout.value_size != 4 {
            return Err(mismatch(Mismatch::ValueSize));
        }
        Ok(Self(map))
    }
}

impl PerfArray {
    /// Open a buffer of `pages` memory pages for each CPU that is online,
    /// and receive the events that a program sends. The number of pages must
    /// be a power of two.
    ///
    /// `T` must be the type that the program sends. Dropping the reader takes
    /// its buffers out of the map, and the program's events are lost again.
    /// A CPU that comes online later gets no buffer.
    ///
    /// # Errors
    ///
    /// Returns kernel errors, and rejects another number of pages or a map
    /// that is already filled.
    pub fn events<T: Plain>(&self, pages: usize) -> io::Result<PerfEvents<T>> {
        if !pages.is_power_of_two() {
            return Err(invalid("the number of pages must be a power of two"));
        }

        // SAFETY: This call has no pointers and returns a new descriptor.
        let ready = unsafe {
            let fd = libc::epoll_create1(libc::EPOLL_CLOEXEC);
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            OwnedFd::from_raw_fd(fd)
        };
        let buffers = self.fill(|cpu| {
            let event = sys::perf_event(&Event::Output(cpu))?;
            let buffer = Buffer::new(cpu, event.as_fd(), pages)?;
            let mut interest = libc::epoll_event {
                events: libc::EPOLLIN as u32,
                u64: 0,
            };

            // SAFETY: Both descriptors are open, and the kernel only reads
            // the interest.
            let status = unsafe {
                libc::epoll_ctl(
                    ready.as_raw_fd(),
                    libc::EPOLL_CTL_ADD,
                    event.as_raw_fd(),
                    &raw mut interest,
                )
            };
            if status < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok((event, buffer))
        })?;
        Ok(PerfEvents {
            map: Self(self.0.clone()),
            ready,
            buffers,
            next: 0,
            record: Vec::new(),
            lost: 0,
            event: PhantomData,
        })
    }

    /// Count something on each CPU that is online, for `PerfCounters::read`
    /// in the program. A program can also run while the kernel does not
    /// count, see `Reading` there. The counters stay until the last handle of
    /// this map closes.
    ///
    /// # Errors
    ///
    /// Rejects a map that is already filled. Returns kernel errors, for example for a counter that this processor
    /// or virtual machine does not have.
    pub fn count(&self, counter: Counter) -> io::Result<()> {
        self.fill(|cpu| Ok((sys::perf_event(&Event::Count(counter, cpu))?, ())))
            .map(|_| ())
    }

    /// Open an event for each online CPU and store it at that index. After a
    /// failure the map is empty again.
    fn fill<R>(
        &self,
        open: impl FnMut(u32) -> io::Result<(OwnedFd, R)>,
    ) -> io::Result<Vec<(OwnedFd, R)>> {
        let cpus = cpus()?;
        if !self.0.claim() {
            let reason = "the perf event array is already filled";
            return Err(io::Error::new(io::ErrorKind::ResourceBusy, reason));
        }
        self.install(&cpus, open).inspect_err(|_| self.empty(&cpus))
    }

    /// Take the events of these CPUs out of the map.
    fn empty(&self, cpus: &[u32]) {
        for cpu in cpus {
            // SAFETY: This kind has an index as the key. A place that is
            // already empty is reported and needs nothing.
            let _ = unsafe { sys::delete(self.0.as_fd(), &cpu.to_ne_bytes()) };
        }
        self.0.release();
    }

    fn install<R>(
        &self,
        cpus: &[u32],
        mut open: impl FnMut(u32) -> io::Result<(OwnedFd, R)>,
    ) -> io::Result<Vec<(OwnedFd, R)>> {
        let mut opened = Vec::new();
        let mut absent = None;
        for &cpu in cpus {
            let (event, extra) = match open(cpu) {
                // This CPU is offline, or none has such a counter.
                Err(error) if error.raw_os_error() == Some(libc::ENODEV) => {
                    absent = Some(error);
                    continue;
                }
                result => result?,
            };
            let fd = event.as_raw_fd().to_ne_bytes();

            // SAFETY: This kind has an index as the key and takes an open
            // descriptor.
            unsafe { sys::update(self.0.as_fd(), &cpu.to_ne_bytes(), &fd, 0) }?;
            opened.push((event, extra));
        }
        match absent {
            Some(error) if opened.is_empty() => Err(error),
            _ => Ok(opened),
        }
    }
}

/// One event, with where it came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PerfSample<'a, T> {
    /// The CPU that ran the program.
    pub cpu: u32,

    /// What the program sent.
    pub event: T,

    /// Bytes behind the event: the part of the packet that the program added
    /// and then up to seven bytes without a meaning. Send the length of the
    /// packet part in your event.
    pub rest: &'a [u8],
}

/// The reader of all buffers of a perf event array. Every event is of type
/// `T`.
///
/// Events of one CPU arrive in order. Those of different CPUs can be mixed
/// up, so add a time to the event if the order matters.
///
/// ```no_run
/// use std::time::Duration;
/// use rsl_ebpf::loader::{Object, PerfArray, take};
///
/// fn print(object: &mut Object) -> Result<(), Box<dyn std::error::Error>> {
///     let array: PerfArray = take(object, "EVENTS")?;
///     let mut events = array.events::<u64>(8)?;
///     loop {
///         events.wait(Duration::from_secs(1))?;
///         while let Some(sample) = events.read()? {
///             println!("CPU {}: {}", sample.cpu, sample.event);
///         }
///     }
/// }
/// ```
#[derive(Debug)]
pub struct PerfEvents<T> {
    /// Holds the buffers until this value is dropped.
    map: PerfArray,

    /// Becomes readable when a buffer gets an event.
    ready: OwnedFd,

    /// The event and the shared memory of each CPU.
    buffers: Vec<(OwnedFd, Buffer)>,

    /// Buffer to look at first, so that a busy CPU cannot hide the others.
    next: usize,

    /// The record that was read last.
    record: Vec<u8>,

    /// Events that found no room.
    lost: u64,

    /// Events are returned by value.
    event: PhantomData<fn() -> T>,
}

impl<T: Plain> PerfEvents<T> {
    /// Take the next event, or `None` when none is waiting.
    ///
    /// # Errors
    ///
    /// Reports inconsistent shared memory, or an event that is too short for
    /// `T`. After a short one reading can continue with the next event. A
    /// longer event is not noticed, and its other bytes are in `rest`.
    pub fn read(&mut self) -> Result<Option<PerfSample<'_, T>>, EventError> {
        let count = self.buffers.len();

        // Buffers without a record since the last one that had one.
        let mut quiet = 0;
        while quiet < count {
            let (_, buffer) = &mut self.buffers[self.next];
            let kind = buffer.read(&mut self.record)?;
            let cpu = buffer.cpu;
            self.next = (self.next + 1) % count;
            quiet = if kind.is_some() { 0 } else { quiet + 1 };
            match kind {
                Some(SAMPLE) => {
                    let (event, rest) = sample(&self.record)?;
                    return Ok(Some(PerfSample { cpu, event, rest }));
                }
                Some(LOST) => self.lost = self.lost.saturating_add(lost(&self.record)?),
                Some(_) | None => {}
            }
        }
        Ok(None)
    }

    /// Events that Linux dropped because a buffer was full, as far as
    /// [`Self::read`] got.
    #[must_use]
    pub fn lost(&self) -> u64 {
        self.lost
    }

    /// Sleep until an event may be ready. Returns false after the timeout or
    /// a signal, so the caller can check whether to stop.
    ///
    /// # Errors
    ///
    /// Reports a failed poll.
    pub fn wait(&self, timeout: Duration) -> io::Result<bool> {
        // Linux reports each arrival once, even if it was not read.
        if self.buffers.iter().any(|(_, buffer)| buffer.waiting()) {
            return Ok(true);
        }
        match ring::wait([Some(self.ready.as_fd())], timeout) {
            Ok([ready]) => Ok(ready),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The map, for example for its ID.
    #[must_use]
    pub fn map(&self) -> &MapData {
        &self.map.0
    }
}

impl<T> Drop for PerfEvents<T> {
    fn drop(&mut self) {
        let cpus: Vec<_> = self.buffers.iter().map(|(_, buffer)| buffer.cpu).collect();
        self.map.empty(&cpus);
    }
}

/// Becomes readable when events arrive, for an existing event loop. Read
/// until there is no event before you wait again, because Linux reports each
/// arrival once.
impl<T> AsFd for PerfEvents<T> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.ready.as_fd()
    }
}

/// Shared memory of one CPU: a control page and the data.
#[derive(Debug)]
struct Buffer {
    /// The CPU that writes.
    cpu: u32,

    /// Both parts.
    memory: Mapping,

    /// Bytes of the control page.
    page: usize,

    /// Bytes read since the start, without the bits that do not fit.
    tail: usize,
}

impl Buffer {
    fn new(cpu: u32, event: BorrowedFd<'_>, pages: usize) -> io::Result<Self> {
        let page = page_size()?;
        let len = pages
            .checked_add(1)
            .and_then(|pages| pages.checked_mul(page))
            .ok_or_else(|| invalid("too many pages"))?;
        let memory = Mapping::new(event, len, libc::PROT_READ | libc::PROT_WRITE, 0)?;
        Ok(Self {
            cpu,
            memory,
            page,
            tail: 0,
        })
    }

    fn position(&self, at: usize) -> &AtomicUsize {
        // SAFETY: The aligned word lies in the control page, which stays
        // mapped as long as this value.
        unsafe { AtomicUsize::from_ptr(self.memory.as_ptr().add(at).cast()) }
    }

    /// Is there an unread record?
    fn waiting(&self) -> bool {
        self.position(HEAD).load(Ordering::Acquire) != self.tail
    }

    /// Copy the next record without its header, give its room back, and
    /// return its type.
    fn read(&mut self, record: &mut Vec<u8>) -> Result<Option<u32>, Fault> {
        let head = self.position(HEAD).load(Ordering::Acquire);
        let size = self.memory.byte_len() - self.page;

        // SAFETY: The data area follows the control page.
        let data = unsafe { self.memory.as_ptr().add(self.page) };
        let copy = |at: usize, out: &mut [u8]| {
            // SAFETY: `next` asks only for ranges inside the data area, and
            // the kernel leaves records alone that were not given back.
            unsafe { ptr::copy_nonoverlapping(data.add(at), out.as_mut_ptr(), out.len()) };
        };
        let Some((kind, tail)) = next(size, self.tail, head, copy, record)? else {
            return Ok(None);
        };
        self.tail = tail;
        self.position(TAIL).store(tail, Ordering::Release);
        Ok(Some(kind))
    }
}

/// Find the record at `tail` and copy it. Returns its type and the place of
/// the following one. `copy` gets ranges that do not leave the area.
fn next(
    size: usize,
    tail: usize,
    head: usize,
    copy: impl Fn(usize, &mut [u8]),
    record: &mut Vec<u8>,
) -> Result<Option<(u32, usize)>, Fault> {
    let waiting = head.wrapping_sub(tail);
    if waiting == 0 {
        return Ok(None);
    }

    // The size of the area is a power of two, so the lower bits of a position
    // are the place in it. A record can continue at the start of the area.
    let wrapped = |from: usize, out: &mut [u8]| {
        let at = from & (size - 1);
        let (first, second) = out.split_at_mut(out.len().min(size - at));
        copy(at, first);
        copy(0, second);
    };
    let mut header = [0; HEADER];
    if waiting > size {
        return Err(Fault::Overrun);
    }
    if waiting < HEADER {
        return Err(Fault::Truncated);
    }
    wrapped(tail, &mut header);
    let [a, b, c, d, _, _, low, high] = header;
    let len = u16::from_ne_bytes([low, high]);
    if len % 8 != 0 {
        return Err(Fault::Alignment);
    }
    if usize::from(len) < HEADER || usize::from(len) > waiting {
        return Err(Fault::Truncated);
    }
    record.clear();
    record.resize(usize::from(len) - HEADER, 0);
    wrapped(tail.wrapping_add(HEADER), record);
    Ok(Some((
        u32::from_ne_bytes([a, b, c, d]),
        tail.wrapping_add(len.into()),
    )))
}

/// Split a `PERF_RECORD_SAMPLE` with raw data into the event and the rest.
fn sample<T: Plain>(record: &[u8]) -> Result<(T, &[u8]), EventError> {
    let raw = record
        .split_first_chunk()
        .and_then(|(len, raw)| raw.get(..u32::from_ne_bytes(*len) as usize))
        .ok_or(Fault::Truncated)?;
    let (event, rest) = raw.split_at(raw.len().min(size_of::<T>()));
    Ok((T::decode(event)?, rest))
}

/// Number of events in a `PERF_RECORD_LOST`, behind the ID of the buffer.
fn lost(record: &[u8]) -> Result<u64, Fault> {
    record
        .get(8..16)
        .and_then(|bytes| bytes.try_into().ok())
        .map(u64::from_ne_bytes)
        .ok_or(Fault::Truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record as the kernel writes it.
    fn record(kind: u32, body: &[u8]) -> Vec<u8> {
        let len = u16::try_from(HEADER + body.len()).unwrap();
        let mut bytes = kind.to_ne_bytes().to_vec();
        bytes.extend([0; 2]);
        bytes.extend(len.to_ne_bytes());
        bytes.extend(body);
        bytes
    }

    /// Raw data as `bpf_perf_event_output` pads it.
    fn raw(data: &[u8]) -> Vec<u8> {
        let len = (data.len() + 4).next_multiple_of(8) - 4;
        let mut bytes = u32::try_from(len).unwrap().to_ne_bytes().to_vec();
        bytes.extend(data);
        bytes.resize(4 + len, 0xee);
        bytes
    }

    /// Put bytes into an area of 64 bytes, from a position on.
    fn area(from: usize, bytes: &[u8]) -> [u8; 64] {
        let mut area = [0xaa; 64];
        for (at, byte) in (from..).zip(bytes) {
            area[at % 64] = *byte;
        }
        area
    }

    fn read(
        area: &[u8; 64],
        tail: usize,
        head: usize,
    ) -> Result<Option<(u32, usize, Vec<u8>)>, Fault> {
        let mut record = vec![1, 2, 3];
        let copy = |at: usize, out: &mut [u8]| out.copy_from_slice(&area[at..at + out.len()]);
        let found = next(area.len(), tail, head, copy, &mut record)?;
        Ok(found.map(|(kind, tail)| (kind, tail, record)))
    }

    #[test]
    fn a_record_can_wrap_around_at_every_place() {
        let bytes = record(SAMPLE, &raw(&[1, 2, 3, 4, 5, 6, 7, 8, 9]));
        for start in (0..128).step_by(8).chain([usize::MAX - 15]) {
            let end = start.wrapping_add(bytes.len());
            let mut memory = [0; 64];
            for (offset, byte) in bytes.iter().enumerate() {
                let at = start.wrapping_add(offset) % 64;
                memory[at] = *byte;
            }
            let (kind, tail, body) = read(&memory, start, end).unwrap().unwrap();
            assert_eq!((kind, tail), (SAMPLE, end));
            let (event, rest) = sample::<[u8; 8]>(&body).unwrap();
            assert_eq!(event, [1, 2, 3, 4, 5, 6, 7, 8]);
            assert_eq!(rest, [9, 0xee, 0xee, 0xee]);
        }
    }

    #[test]
    fn records_follow_each_other_until_the_head() {
        let mut bytes = record(LOST, &[7u64.to_ne_bytes(), 3u64.to_ne_bytes()].concat());
        bytes.extend(record(SAMPLE, &raw(&5u32.to_ne_bytes())));
        let memory = area(0, &bytes);
        let (kind, tail, body) = read(&memory, 0, 40).unwrap().unwrap();
        assert_eq!((kind, tail, lost(&body)), (LOST, 24, Ok(3)));
        let (kind, tail, body) = read(&memory, tail, 40).unwrap().unwrap();
        assert_eq!((kind, tail), (SAMPLE, 40));
        assert_eq!(sample::<u32>(&body).unwrap(), (5, &[][..]));
        assert_eq!(read(&memory, 40, 40), Ok(None));
    }

    #[test]
    fn damaged_shared_memory_is_an_error_and_never_a_read_outside() {
        let good = record(SAMPLE, &raw(&[0; 12]));
        assert_eq!(read(&area(0, &good), 0, 72), Err(Fault::Overrun));
        assert_eq!(read(&area(0, &good), 8, 0), Err(Fault::Overrun));
        assert_eq!(read(&area(0, &good), 0, 4), Err(Fault::Truncated));
        assert_eq!(read(&area(0, &good), 0, 16), Err(Fault::Truncated));
        for (len, fault) in [(0u16, Fault::Truncated), (12, Fault::Alignment)] {
            let mut bad = good.clone();
            bad[6..8].copy_from_slice(&len.to_ne_bytes());
            assert_eq!(read(&area(0, &bad), 0, 24), Err(fault));
        }

        // The length of the raw data exceeds the record, or is missing.
        for body in [&[200, 0, 0, 0, 1, 2, 3, 4][..], &[]] {
            let error = sample::<u32>(body).unwrap_err();
            assert!(matches!(error, EventError::Ring(Fault::Truncated)));
        }
        assert_eq!(lost(&[0; 8]), Err(Fault::Truncated));
    }

    #[test]
    fn an_event_that_is_too_short_reports_both_sizes() {
        let error = sample::<[u64; 2]>(&raw(&[0; 8])).unwrap_err();
        assert!(matches!(
            error,
            EventError::Size(crate::WrongSize {
                expected: 16,
                actual: 12
            })
        ));
    }
}
