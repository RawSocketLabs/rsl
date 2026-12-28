//! Feed the production [`Reader`] synthetic events without BPF privileges.
//!
//! ```
//! use rsl_ebpf::testing;
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let (mut producer, mut reader) = testing::ring(64 * 1024)?;
//! let pending = producer.reserve(b"first")?;
//! assert!(reader.read()?.is_none());
//! pending.submit();
//! reader.read()?.unwrap().consume();
//! reader.rewind(); // e.g. the sink failed before committing
//! assert_eq!(reader.read()?.unwrap().data(), b"first");
//! reader.read()?.unwrap().consume();
//! reader.publish();
//! # Ok(()) }
//! ```
//!
//! This models single-producer reservations, discard, wraparound and
//! backpressure. It does not emulate readiness notifications or concurrent
//! kernel writers. Use a guest to test real hooks and wakeups.

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd};

use crate::mapping::{Mapping, page_size};
use crate::ring::{BUSY, DISCARD, HEADER, Reader};

/// Private writer for one synthetic ring. It can move to a different
/// thread. Dropping it leaves published reservations available to the reader.
#[derive(Debug)]
pub struct Producer {
    /// Shared consumer page, producer page and two data lengths.
    memory: Mapping,

    /// Native page size, also the offset of the producer cursor.
    page: usize,

    /// Usable address space modulo this power of two.
    capacity: usize,

    /// End of all reservations, including a busy tail.
    next: usize,
}

/// A visible reservation. Dropping without [`Self::submit`] discards it.
#[must_use = "a dropped reservation is discarded"]
pub struct Pending<'a> {
    /// Aligned header borrowed from the writable producer mapping.
    header: &'a AtomicU32,

    /// Payload length and optional discard flag for the commit store.
    word: u32,
}

impl Pending<'_> {
    /// Make this record readable with one release store.
    pub fn submit(mut self) {
        self.word &= !DISCARD;
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.header.store(self.word, Ordering::Release);
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "invalid test ring capacity or payload length",
    )
}

/// Create a private in-memory Linux ring with a power-of-two capacity
/// between one system page and 64 MiB. The file descriptor closes before
/// return. Capacity excludes the two cursor pages.
///
/// # Errors
///
/// Returns an invalid geometry, memfd, mapping or sealing error.
pub fn ring(capacity: u32) -> io::Result<(Producer, Reader)> {
    let page = page_size()?;
    let size = capacity as usize;
    let (file, memory) = pages(size)?;

    // SAFETY: The zero-initialized file contains both aligned cursor
    // pages and two contiguous data lengths. Its only writer below
    // respects the reader's published cursor and the commit protocol.
    let reader = unsafe { Reader::map(&file, capacity) }?;
    let seals =
        libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_FUTURE_WRITE | libc::F_SEAL_SEAL;

    // SAFETY: This fcntl command takes a bitmask. Existing shared
    // mappings remain valid until their respective owners are dropped.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        Producer {
            memory,
            page,
            capacity: size,
            next: 0,
        },
        reader,
    ))
}

/// A file with the pages of an empty ring, and all of them mapped.
pub(crate) fn pages(size: usize) -> io::Result<(File, Mapping)> {
    let page = page_size()?;
    if !size.is_power_of_two() || !(page..=64 << 20).contains(&size) {
        return Err(invalid());
    }
    let len = 2 * (page + size);

    // SAFETY: The name is a static C string and the flags are scalar.
    let fd = unsafe {
        libc::memfd_create(
            c"rsl-test-ring".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: A successful memfd_create returned a new descriptor.
    let file = unsafe { File::from_raw_fd(fd) };
    file.set_len(len as u64)?;
    let memory = Mapping::new(file.as_fd(), len, libc::PROT_READ | libc::PROT_WRITE, 0)?;
    Ok((file, memory))
}

impl Producer {
    /// Write a record immediately.
    ///
    /// # Errors
    ///
    /// See [`Self::reserve`] for oversize and backpressure errors.
    pub fn push(&mut self, payload: &[u8]) -> io::Result<()> {
        self.reserve(payload)?.submit();
        Ok(())
    }

    /// Copy initialized bytes into a busy reservation. Unpublished
    /// consumption does not free space. Forgetting a pending reservation
    /// stalls subsequent reads, just like a producer that never commits.
    ///
    /// # Errors
    ///
    /// Returns `InvalidInput` if the record could never fit, or
    /// `WouldBlock` if the consumer must publish first.
    pub fn reserve(&mut self, payload: &[u8]) -> io::Result<Pending<'_>> {
        let len = u32::try_from(payload.len()).map_err(|_| invalid())?;
        if payload.len() > self.capacity - 2 * HEADER {
            return Err(invalid());
        }
        let stride = (payload.len() + HEADER).next_multiple_of(8);
        let base = self.memory.ptr;

        // SAFETY: Cursor words begin naturally aligned pages. The
        // producer only reads the consumer word, paired with publish.
        let consumed = unsafe { base.cast::<AtomicUsize>().as_ref() }.load(Ordering::Acquire);
        if self.next.wrapping_sub(consumed) >= self.capacity - stride {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let offset = 2 * self.page + (self.next % self.capacity);

        // SAFETY: The header is aligned and in the first data length.
        // The new logical range cannot overlap unpublished records.
        // The reader masks each header separately, so a crossing payload
        // can be written linearly into the second data length.
        let header = unsafe { base.add(offset).cast::<AtomicU32>().as_ref() };
        header.store(len | BUSY, Ordering::Relaxed);
        self.next = self.next.wrapping_add(stride);

        // SAFETY: The native producer word and reserved payload are
        // disjoint. The caller cannot borrow the new payload until the
        // Pending release-store clears BUSY. The source may be an older
        // record, whose bytes remain reserved until publication.
        unsafe {
            base.add(self.page)
                .cast::<AtomicUsize>()
                .as_ref()
                .store(self.next, Ordering::Release);
            base.add(offset + HEADER)
                .as_ptr()
                .copy_from_nonoverlapping(payload.as_ptr(), payload.len());
        }
        Ok(Pending {
            header,
            word: len | DISCARD,
        })
    }
}
